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
    changed_since_read,
};
use tokio_util::sync::CancellationToken;

use super::super::{RepositoryReads, context_failure, is_not_found_context, selection_failure};
use super::{Found, PreparedEdit, Refusal, is_change, is_not_directory, missing_failure};
use crate::filesystem::identity::context::ContextError;
use crate::filesystem::identity::context::descendants::missing::MissingError;
use crate::filesystem::identity::context::descendants::regular::{RetainedRegular, SelectionError};
use crate::filesystem::identity::context::descendants::write::RetainedDirectory;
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
            Found::Absent { missing, ancestor } => self.still_absent(*missing, ancestor, stop)?,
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
            Found::Absent { missing, .. } => *missing,
        };
        let ancestor = walk(&self.reads, &self.names[..existing], deadline, cancel)
            .map_err(|error| self.not_installed(walk_failure(error), &[]))?
            .ok_or_else(|| self.stale(&[]))?;
        if let Found::Absent { ancestor: kept, .. } = &self.found
            && !ancestor
                .is_retained(kept)
                .map_err(|error| self.not_installed(WriteFailure::Io(error), &[]))?
        {
            return Err(self.stale(&[]));
        }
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
        if self.in_place {
            self.overwrite(parent, stop)?;
        } else {
            let temporary = self.stage(parent, &created, stop)?;
            self.swap(parent, &temporary, &created)?;
        }
        self.finish(&directories, &created)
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
    fn still_absent(
        &self,
        missing: usize,
        ancestor: &RetainedDirectory,
        stop: &Stop,
    ) -> Result<bool, WriteFailure> {
        let (deadline, cancel) = (stop.deadline(), stop.cancel());
        let Some(parent) =
            walk(&self.reads, &self.names[..missing], deadline, cancel).map_err(walk_failure)?
        else {
            return Ok(false);
        };
        if !parent.is_retained(ancestor)? {
            return Ok(false);
        }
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
        // The parent's chain to the worktree is checked just before the
        // creation and the new directory's just after, so a parent moved
        // out of the worktree keeps nothing the engine made.
        if let Err(error) = parent.recheck(deadline, cancel) {
            return Err(match walk_failure(error) {
                WriteFailure::Stopped(stopped) => {
                    InstallFailure::Stopped(stopped, created_note(created))
                }
                _ => self.moved(created),
            });
        }
        let made = match parent.create_directory(name) {
            Ok(made) => made,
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
        };
        if made {
            created.push(spelled.clone());
        }
        match parent.select_directory(name, deadline, cancel) {
            Ok(DirectoryContext::NotExcluded(directory)) => {
                if directory.recheck(deadline, cancel).is_ok() {
                    return Ok(directory);
                }
                if made && parent.remove_directory(name).is_ok() {
                    created.pop();
                }
                Err(self.moved(created))
            }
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

mod finish;
mod in_place;
mod place;
use finish::{created_note, with_note};
#[cfg(test)]
mod tests;
