//! What the engine asks a model for: the endpoint and model, the ordered
//! system and conversation content, the tools, and the limits. One request
//! is one attempt of a request operation, under the operation's id.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::Message;
use super::id::{EndpointId, IdError, MAX_ENDPOINT_ID_BYTES, MAX_MODEL_ID_BYTES, ModelId};
use crate::record::{Binding, Effort, JsonObject, Op, SessionId};

/// The key of every catalog entry and every role binding, written as
/// `endpoint/model`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub endpoint: EndpointId,
    pub model: ModelId,
}

/// The longest `endpoint/model` text quoted in an error: the longest valid
/// reference.
const MAX_QUOTED_REF_BYTES: usize = MAX_ENDPOINT_ID_BYTES + 1 + MAX_MODEL_ID_BYTES;

/// Why text names no model.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ModelRefError {
    /// Quoted as given, being no longer than a valid reference.
    #[error("`{0}` is not `endpoint/model`")]
    Shape(String),
    /// Longer than any valid reference, so not quoted.
    #[error("the model reference is {0} bytes, longer than any `endpoint/model`")]
    Long(usize),
    #[error(transparent)]
    Id(#[from] IdError),
}

impl fmt::Display for ModelRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.endpoint, self.model)
    }
}

impl FromStr for ModelRef {
    type Err = ModelRefError;

    /// Splits `text` at its first slash, so the model may itself hold
    /// slashes, as gateway model names do.
    fn from_str(text: &str) -> Result<Self, ModelRefError> {
        let (endpoint, model) = text
            .split_once('/')
            .filter(|(endpoint, model)| !endpoint.is_empty() && !model.is_empty())
            .ok_or_else(|| {
                if text.len() > MAX_QUOTED_REF_BYTES {
                    ModelRefError::Long(text.len())
                } else {
                    ModelRefError::Shape(text.to_owned())
                }
            })?;
        Ok(Self {
            endpoint: endpoint.parse()?,
            model: model.parse()?,
        })
    }
}

impl TryFrom<&Binding> for ModelRef {
    type Error = IdError;

    /// The model a recorded binding names, once it is put to use; a record
    /// written by another build may name one this build refuses.
    fn try_from(binding: &Binding) -> Result<Self, IdError> {
        Ok(Self {
            endpoint: binding.endpoint.parse()?,
            model: binding.model.parse()?,
        })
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
        assert_eq!(model.endpoint, "openrouter".parse::<EndpointId>().unwrap());
        assert_eq!(model.model, "z-ai/glm-5.3".parse::<ModelId>().unwrap());
        assert_eq!(model.to_string(), "openrouter/z-ai/glm-5.3");
        for text in ["", "openrouter", "openrouter/", "/model"] {
            assert_eq!(
                text.parse::<ModelRef>(),
                Err(ModelRefError::Shape(text.to_owned())),
                "{text}"
            );
        }
        let binding = Binding {
            endpoint: "local".to_owned(),
            model: "qwen".to_owned(),
            effort: None,
        };
        assert_eq!(
            ModelRef::try_from(&binding).unwrap().to_string(),
            "local/qwen"
        );
        let long = "x".repeat(20_000);
        assert_eq!(long.parse::<ModelRef>(), Err(ModelRefError::Long(20_000)));
        assert!(!ModelRefError::Long(20_000).to_string().contains("xxxx"));
    }
}
