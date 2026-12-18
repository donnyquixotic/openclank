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

pub use assembler::{Assembler, MAX_ARGS_BYTES, Outcome, Shown};
pub use contract::{
    BoxStream, Cache, Capabilities, InvalidReason, MAX_ATTEMPTS, Provider, ProviderError, Reasoning,
};
pub use id::{
    ENDPOINT_ID_RULE, EndpointId, IdError, MAX_ENDPOINT_ID_BYTES, MAX_MODEL_ID_BYTES, ModelId,
};
pub use request::{
    Limits, ModelRef, ModelRefError, ModelRequest, SystemBlock, Tags, ToolChoice, ToolSpec,
};
pub use stream::{Completion, StopReason, StreamEvent};
pub use usage::{PendingUsage, Prices, Tier, UsageSeen};

use crate::record::JsonObject;

/// The wire protocol of an endpoint.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    /// Chat completions, as OpenRouter, OpenAI and local servers speak it.
    #[serde(rename = "openai_compatible")]
    OpenAiCompatible,
    /// OpenAI's Responses API, which its current models call tools over.
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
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
    /// An image the user attached, in their message.
    Image {
        kind: ImageKind,
        /// The file's bytes, base64-encoded.
        data: String,
    },
    /// For display and the record, never sent back.
    ReasoningSummary {
        text: String,
    },
    /// Provider state echoed back verbatim to the endpoint and protocol it
    /// came from, whichever model runs there, and left out elsewhere.
    Opaque {
        protocol: Protocol,
        payload: Value,
        /// The endpoint whose reply held it: set when the records are
        /// folded, from the request that brought the reply, and never
        /// recorded itself.
        #[serde(skip)]
        endpoint: Option<String>,
    },
}

/// The image formats a model is sent.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageKind {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl ImageKind {
    /// The format `bytes` begin with, or `None` for none of these.
    #[must_use]
    pub const fn of(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0x89, b'P', b'N', b'G', ..] => Some(Self::Png),
            [0xFF, 0xD8, 0xFF, ..] => Some(Self::Jpeg),
            [b'G', b'I', b'F', b'8', ..] => Some(Self::Gif),
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'E',
                b'B',
                b'P',
                ..,
            ] => Some(Self::Webp),
            _ => None,
        }
    }

    /// Its media type, such as `image/png`.
    #[must_use]
    pub const fn media_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }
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
