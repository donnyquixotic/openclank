//! What the engine asks a model for: the endpoint and model, the ordered
//! system and conversation content, the tools, and the limits. One request
//! is one attempt of a D3 request operation.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::Message;
use crate::record::{Effort, JsonObject, Op, SessionId};

/// An endpoint's short lowercase identifier in the catalog, such as
/// `openrouter` or `local-llama`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EndpointId(pub String);

/// A model's name as its endpoint expects it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelId(pub String);

/// The key of every catalog entry and every role binding.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub endpoint: EndpointId,
    pub model: ModelId,
}

/// One request to a model.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRequest {
    pub model: ModelRef,
    pub system: Vec<SystemBlock>,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub tool_choice: ToolChoice,
    /// Dropped for a model without reasoning.
    pub effort: Option<Effort>,
    pub limits: Limits,
    pub tags: Tags,
}

/// A block of the system prompt.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemBlock {
    pub text: String,
    /// Set after the stable prefix, where a prefix cache may be split; an
    /// adapter uses it or ignores it.
    pub cache_boundary: bool,
}

/// A tool the model may call.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// The JSON Schema of its arguments.
    pub parameters: JsonObject,
}

/// Whether and how the model must call a tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolChoice {
    /// The model decides.
    Auto,
    /// The model calls no tool.
    None,
    /// The model calls some tool.
    Required,
    /// The model calls the tool of this name.
    Named(String),
}

/// The bounds a request runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Before any thinking budget the effort adds.
    pub max_output_tokens: u32,
    /// The longest silence between two events.
    pub idle_timeout: Duration,
    /// The longest a whole response may take.
    pub total_timeout: Duration,
}

/// The D3 operation a request is an attempt of.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tags {
    pub session: SessionId,
    pub op: Op,
    /// From 1.
    pub attempt: u32,
}
