//! The contract between the session's admission of an edit or a write and
//! the confined file access that performs it. Preparation runs on a worker
//! before the permission decision and reads the target only to find the
//! change; under the worktree lock the change is revalidated and, once its
//! intent is durable, installed. Every preparation result carries the
//! spellings it classified, which the engine checks against the latest
//! restrictions before anything about the path is published.

use std::io;

use super::{Stop, Stopped, WriteCall, WriteTool};
use crate::permissions::{FileRestrictions, Spelling};
use crate::record::{AfterImage, EditClass, PathRef, PolicyDenial, Preimage};

/// Confined file access for the edit tools, supplied by the binary.
pub trait WriteBackend: Send + Sync {
    /// Whether this backend performs `tool`; a turn offers no other.
    fn implements(&self, tool: WriteTool) -> bool;

    /// Classifies, selects and reads the target of `call` and computes the
    /// change, releasing nothing to the model. A spelling that reaches one
    /// of `restrictions` is denied before any content is opened. Checks
    /// `stop` at bounded steps and returns promptly once it says to stop.
    fn prepare(
        &self,
        call: &WriteCall,
        restrictions: &FileRestrictions,
        stop: &Stop,
    ) -> PreparedWrite;

    /// Takes the worktree lock, waiting until `stop` says to stop.
    ///
    /// # Errors
    ///
    /// Returns [`LockFailure`] when the lock was not taken.
    fn lock(&self, stop: &Stop) -> Result<WorktreeLock, LockFailure>;
}

/// What preparing a call found, with every spelling it classified.
pub struct PreparedWrite {
    /// The requested, intermediate, expanded and canonical spellings, each
    /// leg of each, and every missing name a creation makes.
    pub spellings: Vec<Spelling>,
    /// Withheld from the model until the spellings pass the live check.
    pub preparation: Preparation,
}

/// How preparation ended.
pub enum Preparation {
    /// A spelling reaches a restriction; the call is denied.
    Denied(PolicyDenial),
    /// The call cannot apply; nothing about it changes the decision.
    Failed(WriteFailure),
    /// The change is computed and may be installed once its intent is durable.
    Ready(Box<dyn PreparedChange>),
}

/// A computed change, revalidated and installed at most once, under the
/// worktree lock.
pub trait PreparedChange: Send {
    /// What the change is, as its intent and display record it.
    fn change(&self) -> &Change;

    /// Checks that the target and its missing ancestors are still as
    /// preparation found them, and returns the existing target's bytes,
    /// read again whole and matching its preimage, which the engine keeps
    /// as the undo baseline; `None` for a creation.
    ///
    /// # Errors
    ///
    /// Returns [`WriteFailure`] when they changed or could not be checked.
    fn revalidate(&mut self, stop: &Stop) -> Result<Option<Vec<u8>>, WriteFailure>;

    /// Creates the missing directories, installs the new contents and makes
    /// every new entry durable, then returns the result the model receives.
    ///
    /// # Errors
    ///
    /// Returns [`InstallFailure`] when nothing or not all of it was installed.
    fn install(self: Box<Self>, stop: &Stop) -> Result<String, InstallFailure>;
}

/// A change as preparation computed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Which file, and what it held before the change.
    pub target: Target,
    /// Computed from the arguments and the preimage, before the intent.
    pub after: AfterImage,
    /// The unbounded description shown before the change is installed: a
    /// header, the resolved path when a link was followed, and the diff.
    pub display: String,
}

/// The file a change writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// An existing file, as its last observation recorded it.
    Existing(Preimage),
    /// A new file: the stored spelling of the deepest existing ancestor
    /// joined with the whole missing suffix, which preparation found absent.
    Created(PathRef),
}

impl Change {
    /// The stored spelling the change writes.
    #[must_use]
    pub fn path(&self) -> &str {
        match &self.target {
            Target::Existing(preimage) => &preimage.path,
            Target::Created(path) => path,
        }
    }

    /// What the file holds before the change; `None` for a creation.
    #[must_use]
    pub const fn preimage(&self) -> Option<&Preimage> {
        match &self.target {
            Target::Existing(preimage) => Some(preimage),
            Target::Created(_) => None,
        }
    }

    /// The paths the intent records as observed absent: the created path,
    /// or none.
    #[must_use]
    pub const fn observed_absent(&self) -> &[PathRef] {
        match &self.target {
            Target::Existing(_) => &[],
            Target::Created(path) => std::slice::from_ref(path),
        }
    }
}

/// Why an edit or a write cannot apply before its intent.
#[derive(Debug, thiserror::Error)]
pub enum WriteFailure {
    /// Classified for the edit's reliability: `no_match`, `ambiguous`,
    /// `stale` or `malformed`, with the guidance the model receives.
    #[error("{message}")]
    Edit {
        /// Never `applied` or `not_observed_absent`.
        class: EditClass,
        /// Names the class.
        message: String,
    },
    /// A link, kind or size refusal, as fixed text without content.
    #[error("{0}")]
    Refused(String),
    /// The model is told the error's kind.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Cancelled, or past preparation's deadline.
    #[error(transparent)]
    Stopped(#[from] Stopped),
}

/// Why the worktree lock was not taken.
#[derive(Debug, thiserror::Error)]
pub enum LockFailure {
    /// Another session held it until the deadline.
    #[error("the worktree lock was held until the deadline")]
    Busy,
    /// The turn was cancelled while waiting.
    #[error("the wait for the worktree lock was cancelled")]
    Cancelled,
    /// The lock could not be taken for another reason.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Why an install did not complete; each carries the result the model
/// receives, naming any directories already created.
#[derive(Debug, thiserror::Error)]
pub enum InstallFailure {
    /// The target changed between the intent and the install; nothing was
    /// written.
    #[error("{0}")]
    Stale(String),
    /// A racing entry or a refused creation; nothing was written.
    #[error("{0}")]
    Execution(String),
    /// The file system failed, possibly after the new contents were installed.
    #[error("{message}")]
    Io {
        /// States the possible visible effect.
        message: String,
        /// Whether the final name holds the new contents, whose durability
        /// is then unproven.
        installed: bool,
    },
    /// Stopped before the install started; nothing was installed. The
    /// message names any directories already created, and is empty when
    /// there are none.
    #[error("{1}")]
    Stopped(Stopped, String),
}

/// The worktree lock, released when dropped.
pub struct WorktreeLock {
    _guard: Box<dyn Send>,
}

impl WorktreeLock {
    /// A lock held for as long as `guard` lives.
    #[must_use]
    pub fn new(guard: Box<dyn Send>) -> Self {
        Self { _guard: guard }
    }
}
