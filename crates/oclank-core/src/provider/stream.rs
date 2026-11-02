//! What an adapter streams back, in wire order: one event per thing the
//! wire said, ending in `Stop`, a final `Usage` and `Done`, and the
//! completion the engine assembles from them.

use super::ContentBlock;
use super::usage::{PendingUsage, UsageSeen};
use crate::record::Usage;

/// One event of a response stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEvent {
    /// The response began.
    Started {
        /// The provider's id for the response, when it gives one.
        response_id: Option<String>,
    },
    /// Response text.
    TextDelta(String),
    /// Reasoning summary text, shown and recorded and never sent back.
    ReasoningDelta(String),
    /// A tool call began.
    ToolCallStart {
        /// The provider's position for the call; calls may interleave.
        index: u32,
        /// The provider's id for the call.
        id: String,
        /// The tool called.
        name: String,
    },
    /// A fragment of a call's arguments.
    ToolCallArgsDelta {
        /// The call it belongs to.
        index: u32,
        /// The fragment, raw.
        text: String,
    },
    /// A tool call's arguments are complete.
    ToolCallEnd {
        /// The call that ended.
        index: u32,
    },
    /// Provider state echoed back verbatim to the same protocol, complete.
    Opaque(ContentBlock),
    /// The counts seen so far; exactly one is final.
    Usage {
        /// The counts, each absent until the adapter has seen it.
        usage: PendingUsage,
        /// Set once, at the end of the stream; only this one settles.
        is_final: bool,
    },
    /// Why the model stopped.
    Stop(StopReason),
    /// The stream ended.
    Done,
}

/// Why a model stopped generating.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// It finished.
    End,
    /// It called tools and waits for their results.
    ToolUse,
    /// It reached the output limit.
    MaxTokens,
    /// It refused.
    Refusal,
    /// The endpoint's content filter stopped it.
    ContentFilter,
    /// Another reason, as the wire named it.
    Other(String),
}

/// A response as the engine assembled it from its stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// In stream order, rejected tool calls in their safe shape.
    pub content: Vec<ContentBlock>,
    /// `None` when the stream failed before a stop.
    pub stop: Option<StopReason>,
    /// What the record settles by, from `usage_seen` alone.
    pub usage: Usage,
    /// The counts the stream reported.
    pub usage_seen: UsageSeen,
    /// The provider's id for the response, when it gave one.
    pub response_id: Option<String>,
    /// The stream failed after accepting this content.
    pub partial: bool,
}
