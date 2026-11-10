//! Placing a change's contents at its target. The temporary file is staged
//! with the original's owner, group and permission bits, and the target
//! checked once more. An existing file is then exchanged with the
//! temporary in one atomic rename, so the displaced object stays reachable
//! at the temporary's name; the exchange is kept only when the name holds
//! the engine's object, the directory is still where it was, and the
//! displaced object is the one observed with its bytes and mode, and it is
//! undone otherwise. An absent name receives the temporary without
//! replacing anything. A name is only ever removed while it holds the
//! object the engine expects there.

use std::io;
use std::time::Instant;

use oclank_core::tools::{InstallFailure, MAX_EDIT_BYTES, Stop, WriteFailure};
use tokio_util::sync::CancellationToken;

use super::super::super::{content_failure, selection_failure};
use super::super::{Found, PreparedEdit, Refusal, is_change, missing_failure};
use super::finish::{created_note, with_note};
use super::{FINISH_WITHIN, read_failure};
use crate::filesystem::identity::context::descendants::ContextDirectory;
use crate::filesystem::identity::context::descendants::missing::MissingError;
use crate::filesystem::identity::context::descendants::regular::{RetainedRegular, SelectionError};
use crate::filesystem::identity::context::descendants::write::{
    RenameError, Temporary, TemporaryError,
};
use crate::filesystem::identity::regular_file::RegularFileError;

impl PreparedEdit {
    /// Creates and fills the temporary file in `parent`, then checks the
    /// target once more. Nothing is installed when this fails.
    pub(super) fn stage(
        &self,
        parent: &ContextDirectory<'_>,
        created: &[String],
        stop: &Stop,
    ) -> Result<Temporary, InstallFailure> {
        let original = match &self.found {
            Found::Existing(object) => Some(object),
            Found::Absent { .. } => None,
        };
        let temporary = parent
            .create_temporary(original)
            .map_err(|error| self.not_taken(error, created))?;
        let refusal = if let Err(error) = temporary.fill(&self.after) {
            Some(self.unwritten("write", &error, created))
        } else if let Err(stopped) = stop.check() {
            Some(InstallFailure::Stopped(stopped, created_note(created)))
        } else {
            match self.target_unchanged(parent, stop) {
                Ok(true) => None,
                Ok(false) => Some(self.stale(created)),
                Err(failure) => Some(self.not_installed(failure, created)),
            }
        };
        match refusal {
            None => Ok(temporary),
            Some(refusal) => Err(discarded(parent, &temporary, refusal)),
        }
    }

    /// Puts the staged contents at the target and verifies it.
    pub(super) fn swap(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        created: &[String],
    ) -> Result<(), InstallFailure> {
        match &self.found {
            Found::Existing(object) => self.replace(parent, temporary, object, created),
            Found::Absent { .. } => self.create(parent, temporary, created),
        }
    }

    fn replace(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        object: &RetainedRegular,
        created: &[String],
    ) -> Result<(), InstallFailure> {
        if let Err(error) = parent.exchange(temporary, self.file()) {
            let failure = match error {
                RenameError::Unsupported => InstallFailure::Execution(with_note(
                    "This filesystem cannot replace a file atomically while keeping the previous one; nothing was written.",
                    created,
                )),
                RenameError::Exists => {
                    self.unwritten("install", &io::ErrorKind::AlreadyExists.into(), created)
                }
                RenameError::Io(error) => self.unwritten("install", &error, created),
            };
            return Err(discarded(parent, temporary, failure));
        }
        let (deadline, never) = finishing();
        match parent.holds_temporary(self.file(), temporary) {
            Ok(true) => {}
            Ok(false) => return Err(self.foreign_installed(parent, temporary, created)),
            Err(error) => return Err(self.unverified(&error, temporary, created)),
        }
        if parent.recheck(deadline, &never).is_err() {
            return Err(self.exchanged_back(parent, temporary, created, self.moved(created)));
        }
        match self.displaced_unchanged(parent, temporary, object, deadline, &never) {
            Ok(true) => {}
            Ok(false) => {
                return Err(self.exchanged_back(parent, temporary, created, self.stale(created)));
            }
            Err(failure) => {
                let failure = self.not_installed(failure, created);
                return Err(self.exchanged_back(parent, temporary, created, failure));
            }
        }
        self.retire_displaced(parent, temporary, object, created)
    }

    /// Removes the verified displaced object from the temporary's name.
    fn retire_displaced(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        object: &RetainedRegular,
        created: &[String],
    ) -> Result<(), InstallFailure> {
        let at = temporary.name().to_string_lossy();
        match parent.remove_displaced(temporary, object) {
            Ok(true) => {}
            Ok(false) => {
                return Err(self.installed_but(
                    &format!("the previous version at {at} changed and was kept there"),
                    created,
                ));
            }
            Err(error) => {
                return Err(self.installed_but(
                    &format!(
                        "the previous version could not be removed from {at}: {}",
                        error.kind()
                    ),
                    created,
                ));
            }
        }
        match object.lost_one_link() {
            Ok(true) => Ok(()),
            Ok(false) => {
                Err(self.installed_but("the previous version still has another link", created))
            }
            Err(error) => Err(self.installed_but(
                &format!(
                    "the previous version's links could not be checked: {}",
                    error.kind()
                ),
                created,
            )),
        }
    }

    /// Whether the object the exchange moved to the temporary's name is
    /// the one observed, with the observed bytes and permission bits.
    fn displaced_unchanged(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        object: &RetainedRegular,
        deadline: Instant,
        never: &CancellationToken,
    ) -> Result<bool, WriteFailure> {
        if !parent.temporary_holds(temporary, object)? {
            return Ok(false);
        }
        let selected = match parent.select_regular(temporary.name(), deadline, never) {
            Ok(Some(selected)) => selected,
            Ok(None) | Err(SelectionError::Profile(RegularFileError::WrongKind)) => {
                return Ok(false);
            }
            Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(false);
            }
            Err(error) => return Err(read_failure(selection_failure(error))),
        };
        if selected.permissions() != object.permissions() {
            return Ok(false);
        }
        let limit = usize::try_from(MAX_EDIT_BYTES).unwrap_or(usize::MAX);
        let expected = self.change.preimage().map(|preimage| &preimage.hash);
        match selected.acquire_complete(&self.reads.reach.kernel, limit, deadline, never) {
            Ok(content) => Ok(Some(content.hash()) == expected),
            Err(error) if is_change(&error) => Ok(false),
            Err(error) => Err(read_failure(content_failure(error))),
        }
    }

    /// Undoes the exchange, so the name holds again what was there, and
    /// removes the engine's own object; reports `failure` when that worked.
    fn exchanged_back(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        created: &[String],
        failure: InstallFailure,
    ) -> InstallFailure {
        let at = temporary.name().to_string_lossy();
        match parent.exchange(temporary, self.file()) {
            Ok(()) => discarded(parent, temporary, failure),
            Err(error) => InstallFailure::Io {
                message: with_note(
                    &format!(
                        "{failure} The rename could not be undone: {}; the previous file is at {at}.",
                        error_kind(&error)
                    ),
                    created,
                ),
                // What the name holds now decides what the record claims;
                // when it cannot be told, the change counts as installed,
                // so recovery and undo compare before acting.
                installed: !matches!(parent.holds_temporary(self.file(), temporary), Ok(false)),
            },
        }
    }

    /// The name holds an object the engine did not write, which reached
    /// the temporary's name before the rename: the rename is undone and
    /// that object is left where it appeared.
    fn foreign_installed(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        created: &[String],
    ) -> InstallFailure {
        let at = temporary.name().to_string_lossy();
        let undone = match &self.found {
            Found::Existing(_) => parent.exchange(temporary, self.file()),
            Found::Absent { .. } => parent.withdraw(temporary, self.file()),
        };
        match undone {
            Ok(()) => InstallFailure::Execution(with_note(
                &format!(
                    "An entry appeared at the engine's temporary name {at} and was not installed; it was left there and nothing was written."
                ),
                created,
            )),
            Err(_) => InstallFailure::Io {
                message: with_note(
                    &format!(
                        "{} now holds an entry the engine did not write, which appeared at its temporary name {at}.",
                        self.requested
                    ),
                    created,
                ),
                installed: false,
            },
        }
    }

    /// Renames the temporary into the absent name, keeping any entry that
    /// appeared there, and undoes it if the directory moved meanwhile.
    fn create(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        created: &[String],
    ) -> Result<(), InstallFailure> {
        if let Err(error) = parent.install_new(temporary, self.file()) {
            let failure = match error {
                RenameError::Exists => InstallFailure::Execution(with_note(
                    &format!(
                        "{} appeared before it could be created; nothing was written. Read it to see what is there.",
                        self.requested
                    ),
                    created,
                )),
                RenameError::Unsupported => InstallFailure::Execution(with_note(
                    "This filesystem cannot create a file without risking replacing another; nothing was written.",
                    created,
                )),
                RenameError::Io(error) => self.unwritten("install", &error, created),
            };
            return Err(discarded(parent, temporary, failure));
        }
        match parent.holds_temporary(self.file(), temporary) {
            Ok(true) => {}
            Ok(false) => return Err(self.foreign_installed(parent, temporary, created)),
            Err(error) => return Err(self.unverified(&error, temporary, created)),
        }
        let (deadline, never) = finishing();
        if parent.recheck(deadline, &never).is_ok() {
            return Ok(());
        }
        Err(match parent.withdraw(temporary, self.file()) {
            Ok(()) => discarded(parent, temporary, self.moved(created)),
            Err(error) => InstallFailure::Io {
                message: with_note(
                    &format!(
                        "The directory of {} moved during the change, and the new file in it could not be withdrawn: {}.",
                        self.requested,
                        error_kind(&error)
                    ),
                    created,
                ),
                installed: false,
            },
        })
    }

    /// Whether the target is still as revalidation found it, rechecked
    /// with the parent's whole chain.
    fn target_unchanged(
        &self,
        parent: &ContextDirectory<'_>,
        stop: &Stop,
    ) -> Result<bool, WriteFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let selection = |error| read_failure(selection_failure(error));
        match &self.found {
            Found::Existing(object) => match parent.select_regular(self.file(), deadline, cancel) {
                Ok(Some(selected)) => selected
                    .is_unchanged(object, deadline, cancel)
                    .map_err(selection),
                Ok(None) | Err(SelectionError::Profile(RegularFileError::WrongKind)) => Ok(false),
                Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                    Ok(false)
                }
                Err(error) => Err(selection(error)),
            },
            Found::Absent { .. } => match parent.select_missing(&[self.file()], deadline, cancel) {
                Ok(Some(_)) => Ok(true),
                Ok(None) | Err(MissingError::Changed | MissingError::Excluded) => Ok(false),
                Err(error) => match missing_failure(error) {
                    Refusal::Failed(failure) => Err(failure),
                    Refusal::Denied(_) => Ok(false),
                },
            },
        }
    }

    /// The new contents are verified at the name, but `what` went wrong.
    pub(super) fn installed_but(&self, what: &str, created: &[String]) -> InstallFailure {
        InstallFailure::Io {
            message: with_note(
                &format!(
                    "{} now holds the new contents, but {what}; whether they survive a crash is unproven.",
                    self.requested
                ),
                created,
            ),
            installed: true,
        }
    }

    /// The name could not be checked after the rename.
    fn unverified(
        &self,
        error: &io::Error,
        temporary: &Temporary,
        created: &[String],
    ) -> InstallFailure {
        InstallFailure::Io {
            message: with_note(
                &format!(
                    "{} could not be verified after the rename: {}; its previous entry may be at {}.",
                    self.requested,
                    error.kind(),
                    temporary.name().to_string_lossy()
                ),
                created,
            ),
            // Unknown counts as installed, so recovery and undo compare
            // before acting.
            installed: true,
        }
    }

    pub(super) fn moved(&self, created: &[String]) -> InstallFailure {
        InstallFailure::Execution(with_note(
            &format!(
                "The directory of {} moved during the change; nothing was written.",
                self.requested
            ),
            created,
        ))
    }

    /// The temporary could not take the original's place.
    fn not_taken(&self, error: TemporaryError, created: &[String]) -> InstallFailure {
        match error {
            TemporaryError::Owner => InstallFailure::Execution(with_note(
                &format!(
                    "{} belongs to another user, so replacing it would change its owner; nothing was written.",
                    self.requested
                ),
                created,
            )),
            TemporaryError::Group => InstallFailure::Execution(with_note(
                &format!(
                    "The group of {} cannot be given to its replacement; nothing was written.",
                    self.requested
                ),
                created,
            )),
            TemporaryError::Io(error) => self.unwritten("write", &error, created),
        }
    }

    /// A step before the rename failed at `step` with `error`.
    fn unwritten(&self, step: &str, error: &io::Error, created: &[String]) -> InstallFailure {
        InstallFailure::Io {
            message: with_note(
                &format!(
                    "Could not {step} {}: {}; nothing was written.",
                    self.requested,
                    error.kind()
                ),
                created,
            ),
            installed: false,
        }
    }
}

/// The bound of the steps after a rename, which run to completion whatever
/// the turn does.
pub(super) fn finishing() -> (Instant, CancellationToken) {
    (Instant::now() + FINISH_WITHIN, CancellationToken::new())
}

fn error_kind(error: &RenameError) -> String {
    match error {
        RenameError::Io(error) => error.kind().to_string(),
        other => other.to_string(),
    }
}

/// Removes the engine's own `temporary`, never installed, and adds to
/// `failure` what was left at its name when it could not.
fn discarded(
    parent: &ContextDirectory<'_>,
    temporary: &Temporary,
    failure: InstallFailure,
) -> InstallFailure {
    let at = temporary.name().to_string_lossy();
    let left = match parent.remove_temporary(temporary) {
        Ok(true) => return failure,
        Ok(false) => format!("An entry the engine did not write is at {at}; it was left there."),
        Err(error) => format!(
            "The temporary file {at} could not be removed: {}.",
            error.kind()
        ),
    };
    let joined = |message: String| {
        if message.is_empty() {
            left.clone()
        } else {
            format!("{message} {left}")
        }
    };
    match failure {
        InstallFailure::Stale(message) => InstallFailure::Stale(joined(message)),
        InstallFailure::Execution(message) => InstallFailure::Execution(joined(message)),
        InstallFailure::Io { message, installed } => InstallFailure::Io {
            message: joined(message),
            installed,
        },
        InstallFailure::Stopped(stopped, message) => {
            InstallFailure::Stopped(stopped, joined(message))
        }
    }
}
