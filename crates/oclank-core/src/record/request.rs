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
    Planner,
    Implementer,
    Reviewer,
}

/// What a model request is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Turn,
    Compaction,
    Title,
}

/// A request attempt's reservation, written before it leaves the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestReserved {
    pub op: Op,
    /// From 1.
    pub attempt: u32,
    pub purpose: Purpose,
    pub role: Role,
    pub endpoint: String,
    pub model: String,
    pub reservation_usd: Money,
    /// Null when no budget is set.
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
    Completed,
    Cancelled,
    Error,
    /// A crash cut it; written by resume.
    Interrupted,
}

/// Why the model stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    End,
    ToolUse,
    MaxTokens,
    Refusal,
    Other,
}

/// What a request attempt came to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestOutcome {
    pub op: Op,
    pub attempt: u32,
    pub status: RequestStatus,
    pub error: Option<ErrorInfo>,
    pub usage: Usage,
    pub accounting: Accounting,
    pub cost_usd: Cost,
    pub stop_reason: Option<StopReason>,
}

/// A content block as the record stores it, with large fields spilled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StoredBlock {
    Text {
        text: Spill<String>,
    },
    Image {
        media_type: String,
        payload: PayloadRef,
        hash: ContentHash,
        bytes: u64,
    },
    ToolUse {
        /// The provider's call id.
        id: String,
        name: String,
        disposition: Disposition,
        /// Empty for a rejected call.
        args: Spill<JsonObject>,
        /// The redacted copy of a rejected call's arguments.
        display: Option<String>,
    },
    ToolResult {
        tool_use_id: String,
        text: Spill<String>,
        is_error: bool,
    },
    ReasoningSummary {
        text: Spill<String>,
    },
    /// Provider state echoed back verbatim to the same protocol.
    Opaque {
        protocol: Protocol,
        payload: Spill<Value>,
    },
}

/// What a model attempt produced, written with any accepted content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOutput {
    pub op: Op,
    pub attempt: u32,
    pub content: Vec<StoredBlock>,
    /// Whether the stream failed after this content.
    pub partial: bool,
    /// Whether the output limit cut it.
    pub truncated_output: bool,
}
