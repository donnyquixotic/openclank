//! The `openai_compatible` adapter's wire format: chat completions as
//! OpenRouter, OpenAI and local servers speak it, with the dialect flags
//! that tell them apart. Requests are serialized within their bound and
//! screened for credentials; responses are decoded frame by frame into the
//! engine's stream events, in wire order.

mod decode;
mod request;

pub use decode::Decoder;
pub use request::{MAX_REQUEST_BYTES, RequestError, body};

/// How an endpoint's chat-completions dialect differs from the reference;
/// setup presets fill it from data, and the code reads only these flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dialect {
    /// How the request asks for reasoning effort.
    pub reasoning_param: ReasoningParam,
    /// Ask for usage in the final chunk with `stream_options.include_usage`.
    pub usage_include: bool,
    /// Send the output limit as `max_completion_tokens` instead of
    /// `max_tokens`.
    pub max_completion_tokens: bool,
    /// The delta field that carries reasoning text.
    pub reasoning_delta_field: ReasoningField,
}

/// How a request asks for reasoning effort.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReasoningField {
    /// `delta.reasoning`.
    Reasoning,
    /// `delta.reasoning_content`.
    ReasoningContent,
    /// Reasoning text is not read.
    #[default]
    None,
}
