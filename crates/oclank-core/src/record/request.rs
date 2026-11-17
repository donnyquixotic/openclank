//! Records of model requests: each attempt's start and outcome, and the
//! content it produced.

use serde::{Deserialize, Serialize};

use super::types::{ErrorInfo, Money, Op, Usage};
use crate::provider::{self, ContentBlock};

/// A request attempt, written before it leaves the host; the first
/// attempt's record opens the operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestStarted {
    pub op: Op,
    /// From 1.
    pub attempt: u32,
    pub endpoint: String,
    pub model: String,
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

/// What a request attempt came to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestOutcome {
    pub op: Op,
    pub attempt: u32,
    pub status: RequestStatus,
    pub error: Option<ErrorInfo>,
    /// As far as the stream reported it.
    pub usage: Usage,
    /// The usage at the model's prices; null when the model has none.
    pub cost_usd: Option<Money>,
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
