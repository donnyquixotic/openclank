//! Placing a change's contents at its target. The temporary file is staged
//! and the target checked once more; an existing file is then exchanged
//! with the temporary in one atomic rename, so the displaced object stays
//! reachable until it is verified to be the one observed, and an absent
//! name receives the temporary without replacing anything. Nothing is
//! claimed as installed until the final name is verified to hold the
//! engine's object, and an entry another writer put there is given back,
//! never removed.

use std::io;
use std::time::Instant;

use oclank_core::tools::{InstallFailure, Stop, WriteFailure, WriteTool};
use tokio_util::sync::CancellationToken;

use super::super::super::observations::Observation;
use super::super::{Found, PreparedEdit, Refusal, missing_failure};
use super::{FINISH_WITHIN, read_failure};
use crate::filesystem::identity::context::descendants::ContextDirectory;
use crate::filesystem::identity::context::descendants::missing::MissingError;
use crate::filesystem::identity::context::descendants::regular::{RetainedRegular, SelectionError};
use crate::filesystem::identity::context::descendants::write::{RenameError, Temporary};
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
        let permissions = match &self.found {
            Found::Existing(object) => Some(object.permissions()),
            Found::Absent(_) => None,
        };
        let temporary = parent
            .create_temporary(permissions)
            .map_err(|error| self.unwritten("write", &error, created))?;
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
            Found::Absent(_) => self.create(parent, temporary, created),
        }
    }

    /// Exchanges the temporary with the existing file; keeps the exchange
    /// only when the name holds the engine's object and the displaced one
    /// is the object observed, which is then removed.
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
        let at = temporary.name().to_string_lossy();
        match parent.holds_temporary(self.file(), temporary) {
            Ok(true) => {}
            Ok(false) => return Err(self.foreign_installed(parent, temporary, created)),
            Err(error) => {
                return Err(InstallFailure::Io {
                    message: with_note(
                        &format!(
                            "{} could not be verified after the rename: {}; the previous file may be at {at}.",
                            self.requested,
                            error.kind()
                        ),
                        created,
                    ),
                    installed: false,
                });
            }
        }
        if !parent.temporary_holds(temporary, object).unwrap_or(false) {
            return Err(self.racer_restored(parent, temporary, created));
        }
        parent.remove_temporary(temporary).map_err(|error| {
            self.installed_but(
                &format!(
                    "the previous version could not be removed from {at}: {}",
                    error.kind()
                ),
                created,
            )
        })?;
        if !object.lost_one_link().unwrap_or(false) {
            return Err(self.installed_but(
                "the previous version's links could not be verified",
                created,
            ));
        }
        Ok(())
    }

    /// Another writer replaced the file after the last check: its entry
    /// goes back to the name, and only the engine's own object is removed.
    fn racer_restored(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        created: &[String],
    ) -> InstallFailure {
        let at = temporary.name().to_string_lossy();
        match parent.exchange(temporary, self.file()) {
            Ok(()) => discarded(parent, temporary, self.stale(created)),
            Err(_) => self.installed_but(
                &format!("the entry another writer saved there is kept at {at}"),
                created,
            ),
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
            Found::Absent(_) => parent.withdraw(temporary, self.file()),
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
    /// appeared there.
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
            Ok(true) => Ok(()),
            Ok(false) | Err(_) => Err(self.foreign_installed(parent, temporary, created)),
        }
    }

    /// Whether the target is still as revalidation found it, rechecked
    /// with the parent's whole chain.
    fn target_unchanged(
        &self,
        parent: &ContextDirectory<'_>,
        stop: &Stop,
    ) -> Result<bool, WriteFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let selection = |error| read_failure(super::super::super::selection_failure(error));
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
            Found::Absent(_) => match parent.select_missing(&[self.file()], deadline, cancel) {
                Ok(Some(_)) => Ok(true),
                Ok(None) | Err(MissingError::Changed | MissingError::Excluded) => Ok(false),
                Err(error) => match missing_failure(error) {
                    Refusal::Failed(failure) => Err(failure),
                    Refusal::Denied(_) => Ok(false),
                },
            },
        }
    }

    /// Syncs every directory whose entries changed, deepest first, then
    /// advances the observation; the contents are verified at the name by
    /// now, so a failure only leaves their durability unproven.
    pub(super) fn finish(
        &self,
        directories: &[ContextDirectory<'_>],
        created: &[String],
    ) -> Result<String, InstallFailure> {
        let (deadline, never) = (Instant::now() + FINISH_WITHIN, CancellationToken::new());
        for directory in directories.iter().rev() {
            directory.sync(deadline, &never).map_err(|error| {
                self.installed_but(&format!("a directory sync failed: {error}"), created)
            })?;
        }
        if let Ok(mut observations) = self.reads.observations() {
            let installed = directories.last().and_then(|parent| {
                parent
                    .select_regular(self.file(), deadline, &never)
                    .ok()
                    .flatten()
                    .and_then(|selected| selected.retain().ok())
            });
            match installed {
                Some(object) => observations.record(
                    self.stored().to_owned(),
                    Observation::new(object, self.change.after.hash.clone()),
                ),
                None => observations.retire(self.stored()),
            }
        }
        Ok(with_note(&self.result(), created))
    }

    fn result(&self) -> String {
        let path = &self.requested;
        match (self.tool, &self.found) {
            (WriteTool::Edit, _) => format!(
                "Applied edit to {path}: {} removed, {} added.",
                counted(self.lines.0, "line"),
                counted(self.lines.1, "line")
            ),
            (WriteTool::Write, Found::Existing(_)) => {
                format!("Wrote {path} ({}).", counted(self.after.len(), "byte"))
            }
            (WriteTool::Write, Found::Absent(_)) => {
                format!("Created {path} ({}).", counted(self.after.len(), "byte"))
            }
        }
    }

    /// The new contents are verified at the name, but `what` went wrong.
    fn installed_but(&self, what: &str, created: &[String]) -> InstallFailure {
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

/// Removes the engine's own `temporary`, never installed, and adds to
/// `failure` that its removal failed, naming it, when it did.
fn discarded(
    parent: &ContextDirectory<'_>,
    temporary: &Temporary,
    failure: InstallFailure,
) -> InstallFailure {
    let Err(error) = parent.remove_temporary(temporary) else {
        return failure;
    };
    let left = format!(
        "The temporary file {} could not be removed: {}.",
        temporary.name().to_string_lossy(),
        error.kind()
    );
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

/// `n` of `unit`, pluralized.
fn counted(n: usize, unit: &str) -> String {
    if n == 1 {
        format!("1 {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

/// The sentence naming the directories created, empty when there are none.
pub(super) fn created_note(created: &[String]) -> String {
    if created.is_empty() {
        String::new()
    } else {
        format!("Created directories: {}.", created.join(", "))
    }
}

pub(super) fn with_note(message: &str, created: &[String]) -> String {
    let note = created_note(created);
    if note.is_empty() {
        message.to_owned()
    } else {
        format!("{message} {note}")
    }
}
