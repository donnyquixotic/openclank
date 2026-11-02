//! Records of compaction attempts.

use serde::{Deserialize, Serialize};

use super::types::{Op, PathRef, Seq, Spill};

/// A context summary produced by a compaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compaction {
    pub op: Op,
    /// Becomes a context note in the conversation.
    pub summary: Spill<String>,
    /// The `[from, to]` record ranges the summary replaces.
    pub omitted: Vec<[Seq; 2]>,
    pub paths_touched: Vec<PathRef>,
    pub tokens_before: u64,
    pub tokens_after: u64,
}

/// What started a compaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionTrigger {
    Manual,
    Threshold,
    Overflow,
}

/// A compaction attempt began, before its request is reserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionStarted {
    /// This record's own `seq`.
    pub op: Op,
    pub turn: u32,
    pub trigger: CompactionTrigger,
    /// The episode that counts its attempts.
    pub episode: Seq,
    /// Within the episode, from 1.
    pub attempt: u32,
    /// The model request that performs it.
    pub request_op: Op,
}

/// Why a compaction attempt produced no usable headroom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionFailure {
    /// The rebuilt request would not fit.
    NoHeadroom,
    ProviderError,
    /// A crash or a cancellation cut it.
    Interrupted,
}

/// A compaction attempt did not produce usable headroom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionFailed {
    pub op: Op,
    pub reason: CompactionFailure,
    pub tokens_before: u64,
    pub tokens_after: u64,
}
