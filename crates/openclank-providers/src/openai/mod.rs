//! The `openai_compatible` adapter's wire format: chat completions as
//! OpenRouter, OpenAI and local servers speak it, with the dialect flags
//! that tell them apart. Requests are serialized with the configured keys
//! replaced; responses are decoded frame by frame into
//! the engine's stream events, in wire order. A server's own list of the
//! models it serves is read here too.

mod decode;
mod provider;
mod request;
mod served;

pub use decode::Decoder;
pub use provider::{Endpoint, OpenAiCompatible};
pub use request::body;
use serde::Deserialize;
pub use served::served;

/// How an endpoint's chat-completions dialect differs from the reference;
/// setup presets fill it from data, and the code reads only these flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Dialect {
    /// With `None`, an effort the request asks for is not sent.
    pub reasoning_param: ReasoningParam,
    /// Ask for usage in the final chunk with `stream_options.include_usage`.
    pub usage_include: bool,
    /// Send the output limit as `max_completion_tokens` instead of
    /// `max_tokens`.
    pub max_completion_tokens: bool,
    /// Where reasoning text arrives, which endpoints name independently of
    /// how they are asked for it; with `None` it is not read.
    pub reasoning_delta_field: ReasoningField,
}

/// How a request asks for reasoning effort.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningParam {
    /// `reasoning_effort: "low" | "medium" | "high"`.
    ReasoningEffort,
    /// `reasoning: {"effort": …}`.
    ReasoningObject,
    /// Effort is not sent.
    #[default]
    None,
}

/// Which delta field carries reasoning text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningField {
    /// `delta.reasoning`.
    Reasoning,
    /// `delta.reasoning_content`.
    ReasoningContent,
    /// Reasoning text is not read.
    #[default]
    None,
}
