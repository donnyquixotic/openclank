//! The file tools, as portable code over the session's [`Workspace`]: `read`,
//! `list`, `glob` and `grep`, and the changes `edit` and `write` compute and
//! save. Each operation is synchronous and checks its [`Stop`] while it walks;
//! the session runs it on a thread once its decision and intent allow.

mod change;
mod guidance;
mod search;
pub(super) mod text;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub(crate) use change::CHANGED;
pub use change::Change;

use super::{MAX_EDIT_BYTES, ReadArgs, Stop, Stopped};
use crate::hash::ContentHash;
use crate::permissions::Exclusions;
use crate::redact::Redactor;
use crate::workspace::{Location, Workspace};

/// The file tools of one session, with what the session has seen of each
/// file: the last content it read or wrote, and the nested guidance it gave.
pub struct FileTools {
    workspace: Workspace,
    /// Redacts a line before a result cuts it, since a cut through a key
    /// would leave a part of it that redaction no longer recognizes.
    redactor: Arc<Redactor>,
    guidance: String,
    /// The repository's `AGENTS.md` files in `guidance`, by their names
    /// from its top: `AGENTS.md`, `crates/AGENTS.md`.
    project_guidance: Vec<String>,
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    /// The hash of each file's content as this session last read or wrote it.
    files: HashMap<PathBuf, ContentHash>,
    /// Nested `AGENTS.md` files already added to the conversation.
    guidance: HashSet<PathBuf>,
}

/// Why a read tool did not produce a result.
#[derive(Debug, thiserror::Error)]
pub enum ReadFailure {
    /// Cancelled, or past its deadline.
    #[error(transparent)]
    Stopped(#[from] Stopped),
    /// The file system failed; the model is told the error's kind.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Fixed text, without file content, that the model receives.
    #[error("{0}")]
    Failed(String),
}

impl FileTools {
    /// The tools of a session in `workspace`, with the guidance it starts
    /// with: the personal file at `personal`, then each `AGENTS.md` from the
    /// repository's top down to the workspace, none that `exclusions` name;
    /// `redactor` is the session's.
    #[must_use]
    pub fn new(
        workspace: Workspace,
        personal: Option<&Path>,
        exclusions: &Exclusions,
        redactor: Arc<Redactor>,
    ) -> Self {
        let (guidance, project_guidance) = guidance::at_start(&workspace, personal, exclusions);
        Self {
            workspace,
            redactor,
            guidance,
            project_guidance,
            seen: Mutex::default(),
        }
    }

    /// The same tools for another session, which has seen nothing yet.
    #[must_use]
    pub fn for_new_session(&self) -> Self {
        Self {
            workspace: self.workspace.clone(),
            redactor: Arc::clone(&self.redactor),
            guidance: self.guidance.clone(),
            project_guidance: self.project_guidance.clone(),
            seen: Mutex::default(),
        }
    }

    /// The workspace the tools work in.
    #[must_use]
    pub const fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    /// The guidance the session's prompt carries, labeled by source, or
    /// empty when there is none.
    #[must_use]
    pub fn guidance(&self) -> &str {
        &self.guidance
    }

    /// The repository's `AGENTS.md` files the session starts with, by their
    /// names from its top down, such as `AGENTS.md` and `crates/AGENTS.md`;
    /// empty when it starts with none.
    #[must_use]
    pub fn project_guidance(&self) -> &[String] {
        &self.project_guidance
    }

    /// Reads `args`' line range of the file at `location`, which the session
    /// has already decided may be read, and remembers its content for a later
    /// edit. The first read beneath a nested `AGENTS.md` adds its text.
    ///
    /// # Errors
    ///
    /// Returns [`ReadFailure`] for a directory, a file too large or not text,
    /// a file system error, or a stop.
    pub fn read(
        &self,
        args: &ReadArgs,
        location: &Location,
        exclusions: &Exclusions,
        stop: &Stop,
    ) -> Result<String, ReadFailure> {
        let metadata = fs::metadata(location.path())?;
        if metadata.is_dir() {
            return Err(ReadFailure::Failed(format!(
                "{} is a directory; use list to see its entries.",
                location.shown()
            )));
        }
        if !metadata.is_file() {
            return Err(ReadFailure::Failed(format!(
                "{} is not a regular file.",
                location.shown()
            )));
        }
        if metadata.len() > MAX_EDIT_BYTES {
            return Err(ReadFailure::Failed(format!(
                "{} is larger than {} MiB, which read and grep don't open; search or page through it with a shell command.",
                location.shown(),
                MAX_EDIT_BYTES >> 20
            )));
        }
        let bytes = fs::read(location.path())?;
        stop.check()?;
        let shown = text::render(&bytes, args.offset(), args.limit(), &self.redactor)
            .map_err(|refusal| ReadFailure::Failed(refusal.to_string()))?;
        self.seen()
            .files
            .insert(location.path().to_owned(), ContentHash::of(&bytes));
        Ok(self.with_nested_guidance(location, exclusions, shown))
    }

    /// `result` preceded by any nested `AGENTS.md` between the workspace and
    /// `location` that the conversation does not have yet.
    fn with_nested_guidance(
        &self,
        location: &Location,
        exclusions: &Exclusions,
        result: String,
    ) -> String {
        let fresh: Vec<_> = guidance::nested(&self.workspace, location, exclusions, &self.redactor)
            .into_iter()
            .filter(|(file, _)| self.seen().guidance.insert(file.clone()))
            .map(|(_, text)| text)
            .collect();
        if fresh.is_empty() {
            result
        } else {
            fresh.concat() + &result
        }
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        // The map stays consistent whatever a panicking holder did, since
        // every update is a single insert.
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
