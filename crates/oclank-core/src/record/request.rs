//! Records of model requests: each attempt's reservation and outcome, and
//! the content it produced.

use serde::{Deserialize, Serialize};

use super::types::{Cost, ErrorInfo, Money, Op, Usage};
use crate::provider::{self, ContentBlock};

/// A request attempt's reservation, written before it leaves the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestReserved {
    pub op: Op,
    /// From 1.
    pub attempt: u32,
    pub endpoint: String,
    pub model: String,
    pub reservation_usd: Money,
    /// Null when no budget is set.
    pub budget_remaining_usd: Option<Money>,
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

impl From<&provider::StopReason> for StopReason {
    /// The recorded reason; a content filter and any reason the wire named
    /// otherwise are recorded as `other`.
    fn from(reason: &provider::StopReason) -> Self {
        match reason {
            provider::StopReason::End => Self::End,
            provider::StopReason::ToolUse => Self::ToolUse,
            provider::StopReason::MaxTokens => Self::MaxTokens,
            provider::StopReason::Refusal => Self::Refusal,
            provider::StopReason::ContentFilter | provider::StopReason::Other(_) => Self::Other,
        }
    }
}

/// What happened to an attempt's reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accounting {
    /// Usage was reported and the charge is the computed cost.
    Settled,
    /// The attempt provably never left the host; both amounts are zero.
    Released,
    /// The attempt was transmitted without reported usage.
    Uncertain,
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

/// What a model attempt produced, written before its outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOutput {
    pub op: Op,
    pub attempt: u32,
    pub content: Vec<ContentBlock>,
    /// Whether the stream failed after this content.
    pub partial: bool,
    /// Whether the output limit cut it.
    pub truncated_output: bool,
}
