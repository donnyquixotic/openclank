//! Revalidating and installing a prepared change under the worktree lock.
//! Revalidation selects the target again and requires the observed object
//! with its bytes, or the same absence. Installation then creates the
//! missing directories, writes the new contents to a temporary file in the
//! checked parent, renames it into place without ever writing the old
//! object or replacing a racer, verifies the result, syncs every new entry
//! and advances the session's observation.

use std::ffi::OsStr;
use std::io;
use std::time::{Duration, Instant};

use oclank_core::tools::{
    Change, InstallFailure, MAX_EDIT_BYTES, PreparedChange, ReadFailure, Stop, WriteFailure,
    WriteTool, changed_since_read,
};
use tokio_util::sync::CancellationToken;

use super::super::observations::Observation;
use super::super::{RepositoryReads, context_failure, is_not_found_context, selection_failure};
use super::{Found, PreparedEdit, Refusal, is_change, is_not_directory, missing_failure};
use crate::filesystem::identity::context::ContextError;
use crate::filesystem::identity::context::descendants::missing::MissingError;
use crate::filesystem::identity::context::descendants::regular::{RetainedRegular, SelectionError};
use crate::filesystem::identity::context::descendants::write::{NoReplaceError, Temporary};
use crate::filesystem::identity::context::descendants::{ContextDirectory, DirectoryContext};
use crate::filesystem::identity::regular_file::RegularFileError;

/// How long the steps after the rename may take; they run to completion
/// whatever the turn does, so the record never misses a visible effect.
const FINISH_WITHIN: Duration = Duration::from_secs(30);

impl PreparedChange for PreparedEdit {
    fn change(&self) -> &Change {
        &self.change
    }

    fn revalidate(&mut self, stop: &Stop) -> Result<(), WriteFailure> {
        let unchanged = match &self.found {
            Found::Existing(object) => self.existing_unchanged(object, stop)?,
            Found::Absent(missing) => self.still_absent(*missing, stop)?,
        };
        if unchanged {
            return Ok(());
        }
        if let Ok(mut observations) = self.reads.observations() {
            observations.retire(self.stored());
        }
        Err(changed_since_read(&self.requested))
    }

    fn install(self: Box<Self>, stop: &Stop) -> Result<String, InstallFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let existing = match &self.found {
            Found::Existing(_) => self.names.len() - 1,
            Found::Absent(missing) => *missing,
        };
        let ancestor = walk(&self.reads, &self.names[..existing], deadline, cancel)
            .map_err(|error| self.not_installed(walk_failure(error), &[]))?
            .ok_or_else(|| self.stale(&[]))?;
        let mut created = Vec::new();
        let mut directories = vec![ancestor];
        for end in existing + 1..self.names.len() {
            if let Err(stopped) = stop.check() {
                return Err(InstallFailure::Stopped(stopped, created_note(&created)));
            }
            let parent = directories.last().ok_or_else(|| self.stale(&created))?;
            let directory = self.make_directory(parent, end, &mut created, stop)?;
            directories.push(directory);
        }
        let parent = directories.last().ok_or_else(|| self.stale(&created))?;
        let temporary = self.place(parent, &created, stop)?;
        self.finish(&directories, &temporary, &created)
    }
}

impl PreparedEdit {
    fn stored(&self) -> &str {
        self.change.path()
    }

    fn file(&self) -> &OsStr {
        OsStr::new(self.names.last().map_or("", String::as_str))
    }

    /// Whether the target is still the observed object holding the
    /// observed bytes.
    fn existing_unchanged(
        &self,
        object: &RetainedRegular,
        stop: &Stop,
    ) -> Result<bool, WriteFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let parents = &self.names[..self.names.len() - 1];
        let Some(parent) = walk(&self.reads, parents, deadline, cancel).map_err(walk_failure)?
        else {
            return Ok(false);
        };
        let selected = match parent.select_regular(self.file(), deadline, cancel) {
            Ok(Some(selected)) => selected,
            Ok(None) | Err(SelectionError::Profile(RegularFileError::WrongKind)) => {
                return Ok(false);
            }
            Err(SelectionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(false);
            }
            Err(error) => return Err(read_failure(selection_failure(error))),
        };
        if !selected
            .is_unchanged(object, deadline, cancel)
            .map_err(|error| read_failure(selection_failure(error)))?
        {
            return Ok(false);
        }
        let limit = usize::try_from(MAX_EDIT_BYTES).unwrap_or(usize::MAX);
        let expected = self.change.preimage().map(|preimage| &preimage.hash);
        match selected.acquire_complete(&self.reads.reach.kernel, limit, deadline, cancel) {
            Ok(content) => Ok(Some(content.hash()) == expected),
            Err(error) if is_change(&error) => Ok(false),
            Err(error) => Err(read_failure(super::super::content_failure(error))),
        }
    }

    /// Whether the target and every missing directory above it, from the
    /// component at `missing` on, are still absent.
    fn still_absent(&self, missing: usize, stop: &Stop) -> Result<bool, WriteFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let Some(parent) =
            walk(&self.reads, &self.names[..missing], deadline, cancel).map_err(walk_failure)?
        else {
            return Ok(false);
        };
        let absent: Vec<&OsStr> = self.names[missing..].iter().map(OsStr::new).collect();
        match parent.select_missing(&absent, deadline, cancel) {
            Ok(Some(_)) => Ok(true),
            Ok(None) | Err(MissingError::Changed | MissingError::Excluded) => Ok(false),
            Err(error) => match missing_failure(error) {
                Refusal::Failed(failure) => Err(failure),
                Refusal::Denied(_) => Ok(false),
            },
        }
    }

    /// Creates the missing directory `names[end - 1]` in `parent`, or
    /// continues into one a racer created, and selects it.
    fn make_directory<'r>(
        &self,
        parent: &ContextDirectory<'r>,
        end: usize,
        created: &mut Vec<String>,
        stop: &Stop,
    ) -> Result<ContextDirectory<'r>, InstallFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let spelled = self.names[..end].join("/");
        let name = OsStr::new(&self.names[end - 1]);
        match parent.create_directory(name) {
            Ok(true) => created.push(spelled.clone()),
            Ok(false) => {}
            Err(error) => {
                return Err(InstallFailure::Io {
                    message: with_note(
                        &format!(
                            "Could not create the directory {spelled}: {}; nothing was written.",
                            error.kind()
                        ),
                        created,
                    ),
                    installed: false,
                });
            }
        }
        match parent.select_directory(name, deadline, cancel) {
            Ok(DirectoryContext::NotExcluded(directory)) => Ok(directory),
            Ok(DirectoryContext::Excluded) => Err(self.stale(created)),
            Err(error) if is_not_directory(&error) || is_not_found_context(&error) => {
                Err(InstallFailure::Execution(with_note(
                    &format!(
                        "{spelled} appeared as something other than a directory; nothing was written."
                    ),
                    created,
                )))
            }
            Err(error) => Err(self.not_installed(walk_failure(error), created)),
        }
    }

    /// Writes the new contents to a temporary file in `parent`, checks the
    /// target once more and renames the temporary into place. Nothing is
    /// installed when this fails.
    fn place(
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
            .create_temporary(&self.after, permissions)
            .map_err(|error| InstallFailure::Io {
                message: with_note(
                    &format!(
                        "Could not write {}: {}; nothing was written.",
                        self.requested,
                        error.kind()
                    ),
                    created,
                ),
                installed: false,
            })?;
        let refusal = match (stop.check(), self.target_unchanged(parent, stop)) {
            (Err(stopped), _) => Some(InstallFailure::Stopped(stopped, created_note(created))),
            (Ok(()), Err(failure)) => Some(self.not_installed(failure, created)),
            (Ok(()), Ok(false)) => Some(self.stale(created)),
            (Ok(()), Ok(true)) => self.rename(parent, &temporary, created).err(),
        };
        match refusal {
            None => Ok(temporary),
            Some(refusal) => {
                // Only the engine's own name is removed, and a failed
                // removal leaves nothing but that name behind.
                parent.remove_temporary(&temporary).ok();
                Err(refusal)
            }
        }
    }

    /// Whether the target is still as revalidation found it, rechecked
    /// with the parent's whole chain just before the rename.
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

    fn rename(
        &self,
        parent: &ContextDirectory<'_>,
        temporary: &Temporary,
        created: &[String],
    ) -> Result<(), InstallFailure> {
        let nothing_written = |error: io::Error| InstallFailure::Io {
            message: with_note(
                &format!(
                    "Could not install {}: {}; nothing was written.",
                    self.requested,
                    error.kind()
                ),
                created,
            ),
            installed: false,
        };
        match &self.found {
            Found::Existing(_) => parent
                .install_replacing(temporary, self.file())
                .map_err(nothing_written),
            Found::Absent(_) => match parent.install_new(temporary, self.file()) {
                Ok(()) => Ok(()),
                Err(NoReplaceError::Exists) => Err(InstallFailure::Execution(with_note(
                    &format!(
                        "{} appeared before it could be created; nothing was written. Read it to see what is there.",
                        self.requested
                    ),
                    created,
                ))),
                Err(NoReplaceError::Unsupported) => Err(InstallFailure::Execution(with_note(
                    "This filesystem cannot create a file without risking replacing another; nothing was written.",
                    created,
                ))),
                Err(NoReplaceError::Io(error)) => Err(nothing_written(error)),
            },
        }
    }

    /// Verifies the installed object, syncs every directory whose entries
    /// changed, deepest first, and advances the observation. Runs to
    /// completion under its own bound, since the rename is visible.
    fn finish(
        &self,
        directories: &[ContextDirectory<'_>],
        temporary: &Temporary,
        created: &[String],
    ) -> Result<String, InstallFailure> {
        let (deadline, never) = (Instant::now() + FINISH_WITHIN, CancellationToken::new());
        let unproven = |what: &str| InstallFailure::Io {
            message: with_note(
                &format!(
                    "{} now holds the new contents, but {what}; whether they survive a crash is unproven.",
                    self.requested
                ),
                created,
            ),
            installed: true,
        };
        let parent = directories
            .last()
            .ok_or_else(|| unproven("the directory was lost"))?;
        let selected = parent
            .select_regular(self.file(), deadline, &never)
            .ok()
            .flatten()
            .filter(|selected| {
                selected
                    .is_temporary(temporary, deadline, &never)
                    .unwrap_or(false)
            })
            .ok_or_else(|| unproven("the installed file could not be verified"))?;
        let retired = match &self.found {
            Found::Existing(object) => object.lost_one_link().unwrap_or(false),
            Found::Absent(_) => true,
        };
        if !retired || !parent.lacks_temporary(temporary).unwrap_or(false) {
            return Err(unproven("the installation could not be verified"));
        }
        for directory in directories.iter().rev() {
            directory
                .sync(deadline, &never)
                .map_err(|error| unproven(&format!("a directory sync failed: {error}")))?;
        }
        if let Ok(mut observations) = self.reads.observations() {
            match selected.retain() {
                Ok(object) => observations.record(
                    self.stored().to_owned(),
                    Observation::new(object, self.change.after.hash.clone()),
                ),
                Err(_) => observations.retire(self.stored()),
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

    fn stale(&self, created: &[String]) -> InstallFailure {
        InstallFailure::Stale(with_note(
            &format!(
                "{} changed before the edit could be installed; nothing was written. Read it again (edit class: stale).",
                self.requested
            ),
            created,
        ))
    }

    /// The failure of a step before the rename, after which nothing was
    /// installed.
    fn not_installed(&self, failure: WriteFailure, created: &[String]) -> InstallFailure {
        match failure {
            WriteFailure::Stopped(stopped) => {
                InstallFailure::Stopped(stopped, created_note(created))
            }
            WriteFailure::Io(error) => InstallFailure::Io {
                message: with_note(
                    &format!(
                        "Could not reach {}: {}; nothing was written.",
                        self.requested,
                        error.kind()
                    ),
                    created,
                ),
                installed: false,
            },
            WriteFailure::Refused(message) | WriteFailure::Edit { message, .. } => {
                InstallFailure::Execution(with_note(
                    &format!("{message} Nothing was written."),
                    created,
                ))
            }
        }
    }
}

/// The existing directories `names` selected from the root without
/// following links, the deepest returned; `None` when one is gone, is no
/// longer a directory or is now excluded.
fn walk<'r>(
    reads: &'r RepositoryReads,
    names: &[String],
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Option<ContextDirectory<'r>>, ContextError> {
    let mut directory = reads.reach.context.directory(deadline, cancel)?;
    for name in names {
        match directory.select_directory(OsStr::new(name), deadline, cancel) {
            Ok(DirectoryContext::NotExcluded(next)) => directory = next,
            Ok(DirectoryContext::Excluded) => return Ok(None),
            Err(error) if is_not_found_context(&error) || is_not_directory(&error) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(Some(directory))
}

fn walk_failure(error: ContextError) -> WriteFailure {
    read_failure(context_failure(error))
}

fn read_failure(failure: ReadFailure) -> WriteFailure {
    match Refusal::from(failure) {
        Refusal::Failed(failure) => failure,
        Refusal::Denied(_) => WriteFailure::Refused(super::super::EXCLUDED.to_owned()),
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
fn created_note(created: &[String]) -> String {
    if created.is_empty() {
        String::new()
    } else {
        format!("Created directories: {}.", created.join(", "))
    }
}

fn with_note(message: &str, created: &[String]) -> String {
    let note = created_note(created);
    if note.is_empty() {
        message.to_owned()
    } else {
        format!("{message} {note}")
    }
}

#[cfg(test)]
mod tests;
