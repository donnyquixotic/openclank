//! Staging a change's contents and renaming them into place: steps S2 to
//! S6 of D71's Install guarantees. The temporary file is created in the
//! checked parent and filled with its final access; the target is checked
//! as the last operation before the rename; a rename error is settled by
//! looking, never by assuming nothing happened; and only the engine's own
//! temporary is ever removed, by identity, before the rename.

use std::io;

use oclank_core::tools::{InstallFailure, Stop, Stopped, WriteFailure};

use super::super::super::selection_failure;
use super::super::{Found, PreparedEdit, Refusal, missing_failure};
use super::finish::{Verified, created_note, with_note};
use super::read_failure;
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::context::ContextError;
use crate::filesystem::identity::context::descendants::ContextDirectory;
use crate::filesystem::identity::context::descendants::missing::MissingError;
use crate::filesystem::identity::context::descendants::regular::SelectionError;
use crate::filesystem::identity::context::descendants::write::{Filled, RenameError, Temporary};
use crate::filesystem::identity::procfs::ProcfsError;
use crate::filesystem::identity::regular_file::RegularFileError;

impl PreparedEdit {
    /// Steps S2 to S5: creates and fills the temporary file in `parent`,
    /// then checks the chain, the temporary and, last, the target. Nothing
    /// is installed when this fails.
    pub(super) fn stage(
        &self,
        parent: &ContextDirectory<'_>,
        created: &[String],
        stop: &Stop,
    ) -> Result<(Temporary, Filled), InstallFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        if let Err(error) = parent.recheck(deadline, cancel) {
            return Err(self.chain_failed(error, created));
        }
        let access = match &self.found {
            Found::Existing(_) => Some(self.access_now(parent, stop)?),
            Found::Absent { .. } => None,
        };
        let temporary = parent
            .create_temporary(access)
            .map_err(|error| self.unwritten(&error, created))?;
        let filled = match temporary.fill(&self.after) {
            Ok(filled) => filled,
            Err(error) => {
                return Err(discarded(
                    parent,
                    &temporary,
                    self.unwritten(&error, created),
                ));
            }
        };
        if let Err(stopped) = stop.check() {
            let failure = InstallFailure::Stopped(stopped, created_note(created));
            return Err(discarded(parent, &temporary, failure));
        }
        match self.final_check(parent, &temporary, stop, created) {
            Ok(()) => Ok((temporary, filled)),
            // Another object at the temporary's name is left alone.
            Err(failure @ Checked::Foreign(_)) => Err(failure.into()),
            Err(Checked::Refused(failure)) => Err(discarded(parent, &temporary, failure)),
        }
    }

    /// The access the original has now, read through the held parent.
    fn access_now(
        &self,
        parent: &ContextDirectory<'_>,
        stop: &Stop,
    ) -> Result<crate::filesystem::identity::context::descendants::write::Access, InstallFailure>
    {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let selection = |error| self.not_installed(read_failure(selection_failure(error)), &[]);
        let Found::Existing(object) = &self.found else {
            return Err(self.stale(&[]));
        };
        match parent.select_regular(self.file(), deadline, cancel) {
            // Only the observed original, unchanged, says what access the
            // prepared contents may have.
            Ok(Some(selected)) => {
                if !selected
                    .is_unchanged(object, deadline, cancel)
                    .map_err(selection)?
                {
                    return Err(self.stale(&[]));
                }
                selected
                    .access(&self.reads.reach.kernel, deadline, cancel)
                    .map_err(selection)
            }
            Ok(None) | Err(SelectionError::Profile(RegularFileError::WrongKind)) => {
                Err(self.stale(&[]))
            }
            Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                Err(self.stale(&[]))
            }
            Err(error) => Err(selection(error)),
        }
    }

    /// Step S5: the parent's chain, the temporary still at its name, then,
    /// as the last operation before the rename, the target as observed.
    fn final_check(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        stop: &Stop,
        created: &[String],
    ) -> Result<(), Checked> {
        if let Err(error) = parent.recheck(stop.deadline(), stop.cancel()) {
            return Err(Checked::Refused(self.chain_failed(error, created)));
        }
        match parent.keeps_temporary(temporary) {
            Ok(true) => {}
            Ok(false) => return Err(Checked::Foreign(Self::foreign(temporary, created))),
            Err(error) => return Err(Checked::Refused(self.unwritten(&error, created))),
        }
        match self.target_as_checked(parent, stop) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Checked::Refused(self.stale(created))),
            Err(failure) => Err(Checked::Refused(self.not_installed(failure, created))),
        }
    }

    /// Whether the target is as the final check requires: the observed
    /// object with an equal change stamp, or, for a creation, absent.
    pub(super) fn target_as_checked(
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

    /// Step S6: the rename, over the target or into its absence, and S6e
    /// for an error that does not prove nothing was renamed.
    pub(super) fn rename(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        filled: Filled,
        created: &[String],
    ) -> Result<(), InstallFailure> {
        let renamed = match &self.found {
            Found::Existing(_) => parent.install_replacing(temporary, self.file()),
            Found::Absent { .. } => match parent.install_new(temporary, self.file()) {
                Ok(()) => Ok(()),
                Err(RenameError::Exists) => {
                    return Err(discarded(parent, temporary, self.appeared(created)));
                }
                // Some filesystems cannot rename without replacing; then
                // the name is checked absent as the next operation and
                // renamed into, as peers create files (D71 W5).
                Err(RenameError::Unsupported) => match parent.lacks(self.file()) {
                    Ok(true) => parent.install_replacing(temporary, self.file()),
                    Ok(false) => {
                        return Err(discarded(parent, temporary, self.appeared(created)));
                    }
                    Err(error) => {
                        return Err(discarded(
                            parent,
                            temporary,
                            self.unwritten(&error, created),
                        ));
                    }
                },
                Err(RenameError::Io(error)) => Err(error),
            },
        };
        match renamed {
            Ok(()) => Ok(()),
            Err(error) => self.settle(parent, temporary, filled, &error, created),
        }
    }

    /// Step S6e: after a rename error, the outcome is decided by looking,
    /// exhaustively: installed, not renamed, or uncertain, in which case
    /// nothing is touched.
    pub(super) fn settle(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        filled: Filled,
        error: &io::Error,
        created: &[String],
    ) -> Result<(), InstallFailure> {
        let lookup = match self.verify(parent, temporary, filled.mode) {
            Verified::Installed(_) => return Ok(()),
            Verified::Changed => None,
            Verified::Unknown(lookup) => Some(lookup),
        };
        let never_ran = Stop::new(
            tokio_util::sync::CancellationToken::new(),
            std::time::Instant::now() + super::FINISH_WITHIN,
        );
        let not_renamed = matches!(self.target_as_checked(parent, &never_ran), Ok(true))
            && matches!(parent.keeps_temporary(temporary), Ok(true));
        if not_renamed {
            return Err(discarded(parent, temporary, self.unwritten(error, created)));
        }
        self.retire_observation();
        Err(self.uncertain(lookup.as_ref(), created))
    }

    pub(super) fn stale(&self, created: &[String]) -> InstallFailure {
        InstallFailure::Stale(with_note(
            &format!(
                "{} changed before the edit could be installed; nothing was written. Read it again (edit class: stale).",
                self.requested
            ),
            created,
        ))
    }

    /// A chain check before the rename that did not pass: a stop as the
    /// stop it is, a failed lookup as nothing written, and anything else as
    /// F1.
    fn chain_failed(&self, error: ContextError, created: &[String]) -> InstallFailure {
        match error {
            ContextError::Cancelled | ContextError::Kernel(ProcfsError::Cancelled) => {
                InstallFailure::Stopped(Stopped::Cancelled, created_note(created))
            }
            ContextError::TimedOut | ContextError::Kernel(ProcfsError::TimedOut) => {
                InstallFailure::Stopped(Stopped::TimedOut, created_note(created))
            }
            ContextError::Identity(IdentityError::Io(error))
                if !matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                self.unwritten(&error, created)
            }
            _ => self.moved(created),
        }
    }

    /// F1: a chain check failed before the rename.
    pub(super) fn moved(&self, created: &[String]) -> InstallFailure {
        InstallFailure::Execution(with_note(
            &format!(
                "The directory of {} changed during the install; nothing was written.",
                self.requested
            ),
            created,
        ))
    }

    /// F2: the temporary's name holds another object before the rename.
    fn foreign(temporary: &Temporary, created: &[String]) -> InstallFailure {
        InstallFailure::Execution(with_note(
            &format!(
                "An entry the engine did not write is at {}; it was left there and nothing was written.",
                temporary.name().to_string_lossy()
            ),
            created,
        ))
    }

    fn appeared(&self, created: &[String]) -> InstallFailure {
        InstallFailure::Execution(with_note(
            &format!(
                "{} appeared before it could be created; nothing was written. Read it to see what is there.",
                self.requested
            ),
            created,
        ))
    }

    /// A step before the rename, or a rename seen not to have happened,
    /// failed with `error`.
    fn unwritten(&self, error: &io::Error, created: &[String]) -> InstallFailure {
        InstallFailure::Io {
            message: with_note(
                &format!(
                    "Could not install {}: {}; nothing was written.",
                    self.requested,
                    error.kind()
                ),
                created,
            ),
            installed: false,
        }
    }
}

/// Why the final check refused the rename.
enum Checked {
    /// Another object is at the temporary's name, which stays.
    Foreign(InstallFailure),
    /// The engine's own temporary is removed.
    Refused(InstallFailure),
}

impl From<Checked> for InstallFailure {
    fn from(checked: Checked) -> Self {
        match checked {
            Checked::Foreign(failure) | Checked::Refused(failure) => failure,
        }
    }
}

/// Cleanup: removes the engine's own `temporary`, never renamed, after a
/// chain check of its parent, and adds to `failure` what was left at its
/// name when it could not.
pub(super) fn discarded(
    parent: &ContextDirectory<'_>,
    temporary: &Temporary,
    failure: InstallFailure,
) -> InstallFailure {
    let at = temporary.name().to_string_lossy();
    let (deadline, never) = (
        std::time::Instant::now() + super::FINISH_WITHIN,
        tokio_util::sync::CancellationToken::new(),
    );
    let left = if parent.recheck(deadline, &never).is_err() {
        format!("The temporary file {at} was left, since its directory changed.")
    } else {
        match parent.remove_temporary(temporary) {
            Ok(true) => return failure,
            Ok(false) => {
                format!("An entry the engine did not write is at {at}; it was left there.")
            }
            Err(error) => format!(
                "The temporary file {at} could not be removed: {}.",
                error.kind()
            ),
        }
    };
    append(failure, &left)
}

/// `failure` with `sentence` added to its message.
pub(super) fn append(failure: InstallFailure, sentence: &str) -> InstallFailure {
    let joined = |message: String| {
        if message.is_empty() {
            sentence.to_owned()
        } else {
            format!("{message} {sentence}")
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
