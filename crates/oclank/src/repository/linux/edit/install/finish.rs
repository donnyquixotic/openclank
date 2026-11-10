//! Verifying and finishing an installed change: steps S7 to S9 of D71's
//! Install guarantees. Nothing is claimed until the final name is shown to
//! hold the engine's object with one link, its mode and the intended
//! bytes; then the replaced object is inspected, every directory whose
//! entries changed is synced, the session's observation advances, and the
//! result names what changed. Nothing is ever undone.

use std::io;
use std::time::Instant;

use oclank_core::tools::{InstallFailure, WriteTool};
use tokio_util::sync::CancellationToken;

use super::super::super::observations::Observation;
use super::super::{Found, PreparedEdit, is_change};
use super::FINISH_WITHIN;
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::context::ContextError;
use crate::filesystem::identity::context::descendants::ContextDirectory;
use crate::filesystem::identity::context::descendants::regular::content::ContentError;
use crate::filesystem::identity::context::descendants::regular::{RetainedRegular, SelectionError};
use crate::filesystem::identity::context::descendants::write::{Filled, Given, Temporary};
use crate::filesystem::identity::regular_file::RegularFileError;

/// What verification found at the target.
pub(super) enum Verified {
    /// The engine's object, as installed.
    Installed(RetainedRegular),
    /// Something else, or the directory moved.
    Changed,
    /// A lookup failed, so it cannot be told.
    Unknown(io::Error),
}

impl PreparedEdit {
    /// Steps S7 to S9 after a rename that happened.
    pub(super) fn finish(
        &self,
        directories: &[ContextDirectory<'_>],
        temporary: &Temporary,
        filled: Filled,
        created: &[String],
    ) -> Result<String, InstallFailure> {
        let Some(parent) = directories.last() else {
            return Err(self.uncertain(None, created));
        };
        let installed = match self.verify(parent, temporary, filled.mode) {
            Verified::Installed(installed) => installed,
            Verified::Changed => {
                self.retire_observation();
                return Err(self.uncertain(None, created));
            }
            Verified::Unknown(error) => {
                self.retire_observation();
                return Err(self.uncertain(Some(&error), created));
            }
        };
        if let Found::Existing(object) = &self.found {
            match object.retired() {
                Ok(true) => {}
                Ok(false) => {
                    self.retire_observation();
                    return Err(self.installed_but(
                        "another process wrote to the previous version while it was installed; that write was replaced",
                        created,
                    ));
                }
                Err(error) => {
                    self.retire_observation();
                    return Err(self.installed_but(
                        &format!(
                            "the previous version could not be inspected: {}",
                            error.kind()
                        ),
                        created,
                    ));
                }
            }
        }
        let (deadline, never) = finishing();
        for directory in directories.iter().rev() {
            directory.sync(deadline, &never).map_err(|error| {
                self.installed_but(
                    &format!(
                        "a directory sync failed: {error}; whether it survives a crash is unproven"
                    ),
                    created,
                )
            })?;
        }
        self.reads
            .observations()
            .map_err(|_| self.installed_but("this session's read state is unavailable", created))?
            .record(
                self.stored().to_owned(),
                None,
                Observation::new(installed, self.change.after.hash.clone()),
            );
        let mut result = with_note(&self.result(), created);
        if filled.given == Given::Copied {
            result = format!(
                "{result} {} belonged to another user, or its group or access list could not be kept; the edited file belongs to you with its permission bits copied.",
                self.requested
            );
        }
        Ok(match &self.note {
            Some(note) => format!("{result} {note}"),
            None => result,
        })
    }

    /// Step S7: the parent's chain, the engine's object at the final name
    /// and none at the temporary's, one link, the mode the temporary was
    /// given and bytes hashing to the intended after-image.
    pub(super) fn verify(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        mode: u32,
    ) -> Verified {
        let (deadline, never) = finishing();
        match parent.recheck(deadline, &never) {
            Ok(()) => {}
            // A name that no longer leads to the directory is a change;
            // another failed lookup cannot tell.
            Err(ContextError::Identity(IdentityError::Io(error)))
                if !matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return Verified::Unknown(error);
            }
            Err(_) => return Verified::Changed,
        }
        // The identity is checked on the very selection whose bytes are
        // read and which is kept, so nothing can step in between.
        let selected = match parent.select_regular(self.file(), deadline, &never) {
            Ok(Some(selected)) => selected,
            Ok(None)
            | Err(
                SelectionError::Changed
                | SelectionError::Profile(
                    RegularFileError::Changed
                    | RegularFileError::WrongKind
                    | RegularFileError::MultipleLinks,
                ),
            ) => return Verified::Changed,
            Err(
                SelectionError::Io(error) | SelectionError::Profile(RegularFileError::Io(error)),
            ) if !matches!(error.kind(), io::ErrorKind::NotFound) => {
                return Verified::Unknown(error);
            }
            Err(SelectionError::Io(_) | SelectionError::Profile(RegularFileError::Io(_))) => {
                return Verified::Changed;
            }
            Err(error) => return Verified::Unknown(io::Error::other(error.to_string())),
        };
        let placed = selected
            .is_temporary(temporary)
            .and_then(|ours| Ok(ours && parent.lacks(temporary.name())?));
        match placed {
            Ok(true) => {}
            Ok(false) => return Verified::Changed,
            Err(error) => return Verified::Unknown(error),
        }
        if selected.permissions() != mode {
            return Verified::Changed;
        }
        // Anything longer than the intended bytes is not them.
        match selected.acquire_complete(
            &self.reads.reach.kernel,
            self.after.len(),
            deadline,
            &never,
        ) {
            Ok(content) if *content.hash() == self.change.after.hash => match selected.retain() {
                Ok(installed) => Verified::Installed(installed),
                Err(error) => Verified::Unknown(error),
            },
            Ok(_) | Err(ContentError::TooLarge) => Verified::Changed,
            Err(error) if is_change(&error) => Verified::Changed,
            Err(error) => Verified::Unknown(io::Error::other(error.to_string())),
        }
    }

    pub(super) fn retire_observation(&self) {
        if let Ok(mut observations) = self.reads.observations() {
            observations.retire(self.stored());
        }
    }

    /// F3, or F4 when a lookup failed with `error`: the target may not hold
    /// the edit, and nothing is claimed.
    pub(super) fn uncertain(
        &self,
        error: Option<&io::Error>,
        created: &[String],
    ) -> InstallFailure {
        match error {
            None => InstallFailure::Execution(with_note(
                &format!(
                    "{} was changed by another process while the edit was being installed and may not hold the edit; read it again.",
                    self.requested
                ),
                created,
            )),
            Some(error) => InstallFailure::Io {
                message: with_note(
                    &format!(
                        "{} could not be verified after the rename: {}; read it again.",
                        self.requested,
                        error.kind()
                    ),
                    created,
                ),
                installed: false,
            },
        }
    }

    /// The edit is verified at the name, but `what` went wrong after it.
    fn installed_but(&self, what: &str, created: &[String]) -> InstallFailure {
        InstallFailure::Io {
            message: with_note(
                &format!("{} now holds the edit, but {what}.", self.requested),
                created,
            ),
            installed: true,
        }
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
            (WriteTool::Write, Found::Absent { .. }) => {
                format!("Created {path} ({}).", counted(self.after.len(), "byte"))
            }
        }
    }
}

/// The bound of the steps after a rename, which run to completion whatever
/// the turn does.
fn finishing() -> (Instant, CancellationToken) {
    (Instant::now() + FINISH_WITHIN, CancellationToken::new())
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
