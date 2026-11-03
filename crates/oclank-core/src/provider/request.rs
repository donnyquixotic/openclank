//! What the engine asks a model for: the endpoint and model, the ordered
//! system and conversation content, the tools, and the limits. One request
//! is one attempt of a request operation, under the operation's id.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::Message;
use crate::record::{Binding, Effort, JsonObject, Op, SessionId};

/// An endpoint's short lowercase identifier in the catalog, such as
/// `openrouter` or `local-llama`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EndpointId(pub String);

/// A model's name as its endpoint expects it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelId(pub String);

/// The key of every catalog entry and every role binding, written as
/// `endpoint/model`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub endpoint: EndpointId,
    pub model: ModelId,
}

/// Text that is not `endpoint/model`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not `endpoint/model`")]
pub struct NotModelRef(pub String);

impl fmt::Display for ModelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.endpoint.0, self.model.0)
    }
}

impl FromStr for ModelRef {
    type Err = NotModelRef;

    /// Splits `text` at its first slash, so the model may itself hold
    /// slashes, as gateway model names do. Whether the endpoint is a valid
    /// identifier is for the catalog to say.
    fn from_str(text: &str) -> Result<Self, NotModelRef> {
        match text.split_once('/') {
            Some((endpoint, model)) if !endpoint.is_empty() && !model.is_empty() => Ok(Self {
                endpoint: EndpointId(endpoint.to_owned()),
                model: ModelId(model.to_owned()),
            }),
            _ => Err(NotModelRef(text.to_owned())),
        }
    }
}

impl From<&Binding> for ModelRef {
    fn from(binding: &Binding) -> Self {
        Self {
            endpoint: EndpointId(binding.endpoint.clone()),
            model: ModelId(binding.model.clone()),
        }
    }
}

/// One request to a model.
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemBlock {
    pub text: String,
    /// Set after the stable prefix, where a prefix cache may be split; an
    /// adapter uses it or ignores it.
    pub cache_boundary: bool,
}

/// A tool the model may call.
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

/// The operation a request is an attempt of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tags {
    pub session: SessionId,
    pub op: Op,
    /// From 1.
    pub attempt: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_ref_reads_and_writes_as_endpoint_slash_model() {
        let model: ModelRef = "openrouter/z-ai/glm-5.3".parse().unwrap();
        assert_eq!(model.endpoint, EndpointId("openrouter".to_owned()));
        assert_eq!(model.model, ModelId("z-ai/glm-5.3".to_owned()));
        assert_eq!(model.to_string(), "openrouter/z-ai/glm-5.3");
        for text in ["", "openrouter", "openrouter/", "/model"] {
            assert_eq!(
                text.parse::<ModelRef>(),
                Err(NotModelRef(text.to_owned())),
                "{text}"
            );
        }
        let binding = Binding {
            endpoint: "local".to_owned(),
            model: "qwen".to_owned(),
            effort: None,
        };
        assert_eq!(ModelRef::from(&binding).to_string(), "local/qwen");
    }
}
