//! Records of checkpoints and undo.

use serde::{Deserialize, Serialize};

use super::types::{ContentHash, Mode, Op, PathRef, Seq};

/// A checkpoint skipped this path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Excluded {
    /// The path.
    pub path: PathRef,
    /// Why it was skipped.
    pub reason: ExclusionReason,
}

/// Why a path was left out of a checkpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionReason {
    /// The path is protected.
    Protected,
    /// The path matches a secret exclusion.
    SecretExclusion,
    /// The content carries a credential.
    CredentialContent,
    /// The file is a submodule, a socket or a device.
    UnsupportedKind,
    /// The file is above the size cap.
    TooLarge,
}

/// A git tree of the worktree before a turn's first edit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// The turn.
    pub turn: u32,
    /// The git tree id.
    pub tree: String,
    /// The ref keeping the tree alive.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The paths left out.
    pub excluded: Vec<Excluded>,
}

/// A path's state on disk as an undo expects it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectedState {
    /// The path must not exist.
    Absent,
    /// The path must have this content and mode.
    #[serde(untagged)]
    Present {
        /// The content hash.
        hash: ContentHash,
        /// The mode.
        mode: Mode,
    },
}

/// A path's state after an undo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetState {
    /// The path is deleted.
    Absent,
    /// The path is restored from this blob.
    #[serde(untagged)]
    Present {
        /// The git blob id.
        blob: String,
        /// The mode.
        mode: Mode,
    },
}

/// One path of an undo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoPath {
    /// The path.
    pub path: PathRef,
    /// The state the path must be in.
    pub expected: ExpectedState,
    /// The state the undo restores.
    pub target: TargetState,
}

/// An undo was validated and is about to change files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoIntent {
    /// This record's own `seq`.
    pub op: Op,
    /// The `checkpoint` record.
    pub checkpoint: Seq,
    /// Every path, with its expected and target states.
    pub paths: Vec<UndoPath>,
}

/// How an undo ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoStatus {
    /// Every path was restored.
    Ok,
    /// Some paths were refused.
    Partial,
    /// The user cancelled.
    Cancelled,
    /// The user abandoned it after a crash.
    Abandoned,
    /// The user settled it after a crash.
    Reconciled,
}

/// A path an undo refused to touch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedPath {
    /// The path.
    pub path: PathRef,
    /// Why it was refused.
    pub reason: String,
}

/// An undo ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoOutcome {
    /// The undo operation.
    pub op: Op,
    /// How it ended.
    pub status: UndoStatus,
    /// The paths restored.
    pub restored: Vec<PathRef>,
    /// The paths deleted.
    pub deleted: Vec<PathRef>,
    /// The paths refused, with reasons.
    pub refused: Vec<RefusedPath>,
}
