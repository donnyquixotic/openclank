//! The provider contract: the neutral types the engine owns.
//!
//! The engine speaks to models only through these types, and adapters
//! translate them to exactly one wire protocol each. The content blocks here
//! are the ones requests, completions and the session record all carry.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::record::{ContentHash, JsonObject, PayloadRef};

/// The wire protocol of an endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    /// Chat completions, as OpenRouter, OpenAI and local servers speak it.
    #[serde(rename = "openai_compatible")]
    OpenAiCompatible,
    /// The Anthropic messages protocol.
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// Presentation text.
    Text {
        /// The text.
        text: String,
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
        args: JsonObject,
        /// The redacted copy of a rejected call's arguments.
        display: Option<String>,
    },
    /// The result of a tool call.
    ToolResult {
        /// The call this answers.
        tool_use_id: String,
        /// The result text.
        text: String,
        /// Whether the call failed.
        is_error: bool,
    },
    /// A reasoning summary, for display and the record, never sent back.
    ReasoningSummary {
        /// The summary.
        text: String,
    },
    /// Provider state echoed back verbatim to the same protocol.
    Opaque {
        /// The protocol this state belongs to.
        protocol: Protocol,
        /// The state.
        payload: Value,
    },
}
