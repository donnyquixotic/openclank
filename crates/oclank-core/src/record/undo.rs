//! Records of checkpoints and undo.

use serde::{Deserialize, Serialize};

use super::types::{ContentHash, Mode, Op, PathRef, Seq};

/// A checkpoint skipped this path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Excluded {
    pub path: PathRef,
    pub reason: ExclusionReason,
}

/// Why a path was left out of a checkpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionReason {
    Protected,
    SecretExclusion,
    CredentialContent,
    /// A submodule, a socket or a device.
    UnsupportedKind,
    TooLarge,
}

/// A git tree of the worktree before a turn's first edit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub turn: u32,
    /// The git tree id.
    pub tree: String,
    /// The ref keeping the tree alive.
    #[serde(rename = "ref")]
    pub reference: String,
    pub excluded: Vec<Excluded>,
}

/// A path's state on disk as an undo expects it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedState {
    Absent,
    #[serde(untagged)]
    Present {
        hash: ContentHash,
        mode: Mode,
    },
}

/// A path's state after an undo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetState {
    Absent,
    #[serde(untagged)]
    Present {
        /// The git blob id.
        blob: String,
        mode: Mode,
    },
}

/// One path of an undo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoPath {
    pub path: PathRef,
    pub expected: ExpectedState,
    pub target: TargetState,
}

/// An undo was validated and is about to change files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoIntent {
    /// This record's own `seq`.
    pub op: Op,
    /// The `checkpoint` record.
    pub checkpoint: Seq,
    pub paths: Vec<UndoPath>,
}

/// How an undo ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoStatus {
    Ok,
    /// Some paths were refused.
    Partial,
    Cancelled,
    /// The user abandoned it after a crash.
    Abandoned,
    /// The user settled it after a crash.
    Reconciled,
}

/// A path an undo refused to touch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedPath {
    pub path: PathRef,
    pub reason: String,
}

/// An undo ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoOutcome {
    pub op: Op,
    pub status: UndoStatus,
    pub restored: Vec<PathRef>,
    pub deleted: Vec<PathRef>,
    pub refused: Vec<RefusedPath>,
}
