//! The provider contract: the neutral types the engine owns.
//!
//! The engine speaks to models only through these types, and adapters
//! translate them to exactly one wire protocol each. The content blocks here
//! are the ones requests, completions and the session record all carry.

mod assembler;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod contract;
mod id;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod request;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod stream;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod usage;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use assembler::{
    Assembler, MAX_ARGS_BYTES, MAX_BLOCKS, MAX_CALLS, MAX_OPAQUE_BYTES, MAX_TEXT_BYTES, Outcome,
    Shown,
};
pub(crate) use assembler::{MAX_IDENTITY_BYTES, encoded_len};
pub use contract::{
    BoxStream, Cache, Capabilities, InvalidReason, MAX_ATTEMPTS, Provider, ProviderError,
    Reasoning, RefusedReason, TokenEstimate,
};
pub use id::{
    ENDPOINT_ID_RULE, EndpointId, IdError, MAX_ENDPOINT_ID_BYTES, MAX_MODEL_ID_BYTES, ModelId,
};
pub use request::{
    Limits, ModelRef, ModelRefError, ModelRequest, SystemBlock, Tags, ToolChoice, ToolSpec,
};
pub use stream::{Completion, StopReason, StreamEvent};
pub use usage::{PendingUsage, Prices, UsageSeen};

use crate::record::{ContentHash, JsonObject, PayloadRef};

/// The wire protocol of an endpoint.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    /// Chat completions, as OpenRouter, OpenAI and local servers speak it.
    #[serde(rename = "openai_compatible")]
    OpenAiCompatible,
    AnthropicMessages,
}

/// Why a tool call will never run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    /// The arguments did not parse to a JSON object.
    Unparsed,
    /// The stream ended before the arguments did.
    Incomplete,
    /// The call carried a known credential value or a credential pattern.
    Credential,
    /// The call shared its index or its id with another call.
    Duplicate,
}

/// Whether a tool call may proceed to a permission decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    /// The arguments are a validated object.
    Executable,
    /// The call is kept for the conversation and never runs.
    NotExecutable(RejectReason),
}

/// One ordered block of a message.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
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
        args: JsonObject,
        /// The redacted copy of a rejected call's arguments.
        display: Option<String>,
    },
    ToolResult {
        tool_use_id: String,
        text: String,
        is_error: bool,
    },
    /// For display and the record, never sent back.
    ReasoningSummary {
        text: String,
    },
    /// Provider state echoed back verbatim to the same protocol.
    Opaque {
        protocol: Protocol,
        payload: Value,
    },
}

/// Who a message is from.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    Tool,
}

/// One message of a conversation.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: MessageRole,
    pub content: Vec<ContentBlock>,
}
