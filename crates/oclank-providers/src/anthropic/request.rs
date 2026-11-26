//! The Messages request body: the system prompt as text blocks, the
//! conversation with tool results in user messages and the protocol's own
//! blocks echoed verbatim, the tools, and how hard the model thinks. Where
//! the model caches, the end of the stable system prefix and the end of the
//! conversation carry a cache marker each.

use oclank_core::provider::{
    Cache, Capabilities, ContentBlock, Message, MessageRole, ModelRequest, Protocol, Reasoning,
    ToolChoice,
};
use oclank_core::record::{Effort, JsonObject};
use oclank_core::redact::Redactor;
use serde::Serialize;
use serde_json::Value;

use crate::body::{RequestError, written};

/// The beta that lets a request keep a thinking block whose conversation
/// changed, which compaction's kept turns and a mode switch's tools do.
pub(super) const BLOCK_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    system: Vec<Part<'a>>,
    messages: Vec<WireMessage<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<Kind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Thinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<OutputConfig>,
    stream: bool,
}

/// An object that is only its `type`.
#[derive(Clone, Copy, Serialize)]
struct Kind {
    #[serde(rename = "type")]
    kind: &'static str,
}

const EPHEMERAL: Kind = Kind { kind: "ephemeral" };

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Thinking {
    /// The model decides how much to think, as hard as the effort asks;
    /// a block whose conversation changed is dropped rather than refused.
    Adaptive {
        block_binding: BlockBinding,
    },
    Enabled {
        budget_tokens: u32,
    },
}

#[derive(Serialize)]
struct BlockBinding {
    prefix_mismatch_behavior: &'static str,
}

#[derive(Serialize)]
struct OutputConfig {
    effort: &'static str,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'static str,
    content: Vec<Part<'a>>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part<'a> {
    Text {
        text: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<Kind>,
    },
    ToolUse {
        id: &'a str,
        name: &'a str,
        input: &'a JsonObject,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<Kind>,
    },
    ToolResult {
        tool_use_id: &'a str,
        content: &'a str,
        is_error: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<Kind>,
    },
    Image {
        source: ImageSource<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<Kind>,
    },
    /// A block of this protocol's, sent back exactly as it arrived.
    #[serde(untagged)]
    Verbatim(&'a Value),
}

impl Part<'_> {
    /// Marks the cache to end after this part; a verbatim block takes no
    /// marker.
    const fn mark(&mut self) {
        match self {
            Self::Text { cache_control, .. }
            | Self::ToolUse { cache_control, .. }
            | Self::ToolResult { cache_control, .. }
            | Self::Image { cache_control, .. } => *cache_control = Some(EPHEMERAL),
            Self::Verbatim(_) => {}
        }
    }
}

#[derive(Serialize)]
struct ImageSource<'a> {
    /// Always `base64`.
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: &'static str,
    data: &'a str,
}

#[derive(Serialize)]
struct WireTool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: &'a JsonObject,
}

/// The body of `request` for a model that can do what `capabilities`
/// says, with every key `redactor` holds replaced.
///
/// # Errors
///
/// Returns [`RequestError::Unsupported`] should the body not serialize.
pub(super) fn body(
    request: &ModelRequest,
    capabilities: &Capabilities,
    redactor: &Redactor,
) -> Result<Vec<u8>, RequestError> {
    let cached = capabilities.cache != Cache::None;
    let mut system: Vec<Part<'_>> = request
        .system
        .iter()
        .filter(|block| !block.text.is_empty())
        .map(|block| Part::Text {
            text: &block.text,
            cache_control: (cached && block.cache_boundary).then_some(EPHEMERAL),
        })
        .collect();
    if cached && !request.system.iter().any(|block| block.cache_boundary) {
        system.last_mut().map(Part::mark);
    }
    let mut messages = wire_messages(&request.messages);
    if cached
        && let Some(part) = messages
            .last_mut()
            .and_then(|message| message.content.last_mut())
    {
        part.mark();
    }
    let (thinking, max_tokens) = thinking(
        capabilities,
        request.effort,
        request.limits.max_output_tokens,
    );
    let tools: Vec<WireTool<'_>> = request
        .tools
        .iter()
        .map(|tool| WireTool {
            name: &tool.name,
            description: &tool.description,
            input_schema: &tool.parameters,
        })
        .collect();
    let body = Body {
        model: request.model.model.as_str(),
        max_tokens,
        system,
        messages,
        tool_choice: (!tools.is_empty() && request.tool_choice == ToolChoice::None)
            .then_some(Kind { kind: "none" }),
        tools,
        thinking,
        output_config: request
            .effort
            .filter(|_| capabilities.reasoning == Reasoning::Effort)
            .map(|effort| OutputConfig {
                effort: effort_name(effort),
            }),
        stream: true,
    };
    written(&body, redactor)
}

/// How the model thinks and the output limit that leaves room for it. A
/// model told by effort thinks adaptively, whether or not an effort is set,
/// so its earlier thinking is always sent under the drop rule. A model
/// told by budget thinks only when an effort is set, the budget added to
/// the limit within the model's cap, and not at all when it would not fit.
fn thinking(
    capabilities: &Capabilities,
    effort: Option<Effort>,
    max_output_tokens: u32,
) -> (Option<Thinking>, u32) {
    match (capabilities.reasoning, effort) {
        (Reasoning::Effort, _) => (
            Some(Thinking::Adaptive {
                block_binding: BlockBinding {
                    prefix_mismatch_behavior: "drop_block",
                },
            }),
            max_output_tokens,
        ),
        (Reasoning::Budget, Some(effort)) => {
            let budget_tokens = thinking_budget(effort);
            let max_tokens = max_output_tokens
                .saturating_add(budget_tokens)
                .min(capabilities.max_output);
            if budget_tokens < max_tokens {
                (Some(Thinking::Enabled { budget_tokens }), max_tokens)
            } else {
                (None, max_output_tokens)
            }
        }
        (Reasoning::Budget | Reasoning::None, _) => (None, max_output_tokens),
    }
}

/// The thinking tokens an effort buys a model told by budget.
const fn thinking_budget(effort: Effort) -> u32 {
    match effort {
        Effort::Low => 4_096,
        Effort::Medium => 8_192,
        Effort::High => 16_384,
        Effort::Max => 32_768,
    }
}

const fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Max => "max",
    }
}

/// The conversation as the protocol takes it: tool results in user
/// messages, a message that adds to one from the same side joined to it,
/// empty text and reasoning summaries left out, and the opaque blocks of
/// another protocol too.
fn wire_messages(conversation: &[Message]) -> Vec<WireMessage<'_>> {
    let mut messages: Vec<WireMessage<'_>> = Vec::with_capacity(conversation.len());
    for message in conversation {
        let role = match message.role {
            MessageRole::User | MessageRole::Tool => "user",
            MessageRole::Assistant => "assistant",
        };
        let parts = message.content.iter().filter_map(part);
        match messages.last_mut() {
            Some(last) if last.role == role => last.content.extend(parts),
            _ => messages.push(WireMessage {
                role,
                content: parts.collect(),
            }),
        }
        if messages.last().is_some_and(|last| last.content.is_empty()) {
            messages.pop();
        }
    }
    messages
}

fn part(block: &ContentBlock) -> Option<Part<'_>> {
    match block {
        ContentBlock::Text { text } | ContentBlock::HookReason { text } if text.is_empty() => None,
        ContentBlock::Text { text } | ContentBlock::HookReason { text } => Some(Part::Text {
            text,
            cache_control: None,
        }),
        // A call that never runs goes back with its empty arguments, so its
        // result still has a call to answer.
        ContentBlock::ToolUse { id, name, args, .. } => Some(Part::ToolUse {
            id,
            name,
            input: args,
            cache_control: None,
        }),
        ContentBlock::ToolResult {
            tool_use_id,
            text,
            is_error,
        } => Some(Part::ToolResult {
            tool_use_id,
            content: text,
            is_error: *is_error,
            cache_control: None,
        }),
        ContentBlock::Image { kind, data } => Some(Part::Image {
            source: ImageSource {
                kind: "base64",
                media_type: kind.media_type(),
                data,
            },
            cache_control: None,
        }),
        ContentBlock::Opaque {
            protocol: Protocol::AnthropicMessages,
            payload,
        } => Some(Part::Verbatim(payload)),
        ContentBlock::ReasoningSummary { .. } | ContentBlock::Opaque { .. } => None,
    }
}

#[cfg(test)]
mod tests;
