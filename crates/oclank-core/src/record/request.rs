//! Records of model requests: reservations, outcomes and accepted output.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::types::{
    Accounting, ContentHash, Cost, ErrorInfo, JsonObject, Money, Op, PayloadRef, Spill, Usage,
};
use crate::provider::{Disposition, Protocol};

/// Which role a model request serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The planner.
    Planner,
    /// The implementer.
    Implementer,
    /// The reviewer.
    Reviewer,
}

/// What a model request is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// The conversation.
    Turn,
    /// A compaction summary.
    Compaction,
    /// A session title.
    Title,
}

/// A request attempt's reservation, written before it leaves the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestReserved {
    /// The request operation.
    pub op: Op,
    /// The attempt, from 1.
    pub attempt: u32,
    /// What the request is for.
    pub purpose: Purpose,
    /// The role it serves.
    pub role: Role,
    /// The endpoint.
    pub endpoint: String,
    /// The model.
    pub model: String,
    /// The bound reserved against the budget.
    pub reservation_usd: Money,
    /// What the budget had left; null when no budget is set.
    pub budget_remaining_usd: Option<Money>,
    /// The hash of the stable prefix text.
    pub prefix_hash: ContentHash,
    /// The effective billable output limit.
    pub output_limit: u32,
}

/// How a request attempt ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    /// The stream finished.
    Completed,
    /// The user cancelled.
    Cancelled,
    /// The attempt failed.
    Error,
    /// A crash cut it; written by resume.
    Interrupted,
}

/// Why the model stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The model finished.
    End,
    /// The model wants tool results.
    ToolUse,
    /// The output limit was reached.
    MaxTokens,
    /// The model refused.
    Refusal,
    /// Anything else.
    Other,
}

/// What a request attempt came to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestOutcome {
    /// The request operation.
    pub op: Op,
    /// The attempt.
    pub attempt: u32,
    /// How it ended.
    pub status: RequestStatus,
    /// The failure, classified.
    pub error: Option<ErrorInfo>,
    /// The usage reported.
    pub usage: Usage,
    /// What happened to the reservation.
    pub accounting: Accounting,
    /// What it cost.
    pub cost_usd: Cost,
    /// Why the model stopped.
    pub stop_reason: Option<StopReason>,
}

/// A content block as the record stores it, with large fields spilled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StoredBlock {
    /// Presentation text.
    Text {
        /// The text.
        text: Spill<String>,
    },
    /// An image whose bytes live in a payload.
    Image {
        /// The image's media type.
        media_type: String,
        /// The payload holding the bytes.
        payload: PayloadRef,
        /// The hash of the bytes.
        hash: ContentHash,
        /// The size of the image.
        bytes: u64,
    },
    /// A tool call from the model.
    ToolUse {
        /// The provider's call id.
        id: String,
        /// The tool's name.
        name: String,
        /// Whether the call may proceed.
        disposition: Disposition,
        /// The parsed arguments, empty for a rejected call.
        args: Spill<JsonObject>,
        /// The redacted copy of a rejected call's arguments.
        display: Option<String>,
    },
    /// The result of a tool call.
    ToolResult {
        /// The call this answers.
        tool_use_id: String,
        /// The result text.
        text: Spill<String>,
        /// Whether the call failed.
        is_error: bool,
    },
    /// A reasoning summary.
    ReasoningSummary {
        /// The summary.
        text: Spill<String>,
    },
    /// Provider state echoed back verbatim to the same protocol.
    Opaque {
        /// The protocol this state belongs to.
        protocol: Protocol,
        /// The state.
        payload: Spill<Value>,
    },
}

/// What a model attempt produced, written with any accepted content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOutput {
    /// The request operation.
    pub op: Op,
    /// The attempt.
    pub attempt: u32,
    /// The accepted blocks.
    pub content: Vec<StoredBlock>,
    /// Whether the stream failed after this content.
    pub partial: bool,
    /// Whether the output limit cut it.
    pub truncated_output: bool,
}
