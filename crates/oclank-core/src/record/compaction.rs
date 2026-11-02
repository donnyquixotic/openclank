//! Records of compaction attempts.

use serde::{Deserialize, Serialize};

use super::types::{Op, PathRef, Seq, Spill};

/// A context summary produced by a compaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compaction {
    /// The compaction operation.
    pub op: Op,
    /// The summary, a context note in the conversation.
    pub summary: Spill<String>,
    /// The `[from, to]` record ranges the summary replaces.
    pub omitted: Vec<[Seq; 2]>,
    /// The paths the omitted records touched.
    pub paths_touched: Vec<PathRef>,
    /// The context size before.
    pub tokens_before: u64,
    /// The context size after.
    pub tokens_after: u64,
}

/// What started a compaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionTrigger {
    /// The user ran `/compact`.
    Manual,
    /// The meter crossed its threshold.
    Threshold,
    /// A request overflowed the context.
    Overflow,
}

/// A compaction attempt began, before its request is reserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionStarted {
    /// This record's own `seq`.
    pub op: Op,
    /// The turn it belongs to.
    pub turn: u32,
    /// What started it.
    pub trigger: CompactionTrigger,
    /// The episode that counts its attempts.
    pub episode: Seq,
    /// The attempt within the episode, from 1.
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
    /// The request failed.
    ProviderError,
    /// A crash or a cancellation cut it.
    Interrupted,
}

/// A compaction attempt did not produce usable headroom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionFailed {
    /// The compaction operation.
    pub op: Op,
    /// Why it failed.
    pub reason: CompactionFailure,
    /// The context size before.
    pub tokens_before: u64,
    /// The context size after.
    pub tokens_after: u64,
}
