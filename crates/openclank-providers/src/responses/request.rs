//! The Responses request body: the system prompt as the first developer
//! message, the conversation as input items with this protocol's own
//! reasoning items echoed verbatim where they came, the tools, and how hard
//! the model thinks. Nothing is stored on OpenAI's side.

use std::borrow::Cow;

use openclank_core::provider::{
    Capabilities, ContentBlock, Message, MessageRole, ModelRequest, Protocol, Reasoning, ToolChoice,
};
use openclank_core::record::{Effort, JsonObject};
use openclank_core::redact::Redactor;
use serde::Serialize;
use serde_json::Value;

use super::decode::PHASE;
use crate::body::{RequestError, json, written};

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    input: Vec<Item<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Tool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ReasoningParams>,
    max_output_tokens: u32,
    store: bool,
    stream: bool,
}

#[derive(Serialize)]
struct ReasoningParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Item<'a> {
    Message {
        role: &'static str,
        content: Content<'a>,
        /// The phase OpenAI gave the reply, sent back as it came.
        #[serde(skip_serializing_if = "Option::is_none")]
        phase: Option<&'a Value>,
    },
    FunctionCall {
        call_id: &'a str,
        name: &'a str,
        /// The arguments as a JSON string, as the protocol carries them.
        arguments: String,
    },
    FunctionCallOutput {
        call_id: &'a str,
        output: &'a str,
    },
    /// An item of this protocol's, sent back exactly as it arrived.
    #[serde(untagged)]
    Verbatim(&'a Value),
}

#[derive(Serialize)]
#[serde(untagged)]
enum Content<'a> {
    Text(Cow<'a, str>),
    Parts(Vec<Part<'a>>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part<'a> {
    InputText { text: &'a str },
    InputImage { image_url: String },
}

#[derive(Serialize)]
struct Tool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'a str,
    description: &'a str,
    parameters: &'a JsonObject,
    /// Left out, OpenAI tries strict mode, which changes how optional
    /// arguments are given.
    strict: bool,
}

/// The body of `request` for a model that can do what `capabilities` says,
/// asking for summaries of its reasoning when `summaries`, with every key
/// `redactor` holds replaced.
///
/// # Errors
///
/// Returns [`RequestError::Unsupported`] should the body not serialize.
pub(super) fn body(
    request: &ModelRequest,
    capabilities: &Capabilities,
    summaries: bool,
    redactor: &Redactor,
) -> Result<Vec<u8>, RequestError> {
    let system: String = request
        .system
        .iter()
        .map(|block| block.text.as_str())
        .collect();
    let mut input = Vec::with_capacity(request.messages.len() + 1);
    if !system.is_empty() {
        input.push(Item::Message {
            role: "developer",
            content: Content::Text(Cow::Borrowed(&system)),
            phase: None,
        });
    }
    for message in &request.messages {
        items(message, &mut input)?;
    }
    let reasons = capabilities.reasoning != Reasoning::None;
    let reasoning = ReasoningParams {
        effort: request.effort.map(effort_name),
        summary: (reasons && summaries).then_some("auto"),
    };
    let tools = request.tools.iter().map(|tool| Tool {
        kind: "function",
        name: &tool.name,
        description: &tool.description,
        parameters: &tool.parameters,
        strict: false,
    });
    let body = Body {
        model: request.model.model.as_str(),
        input,
        tool_choice: (!request.tools.is_empty()).then_some(match request.tool_choice {
            ToolChoice::Auto => "auto",
            ToolChoice::None => "none",
        }),
        tools: tools.collect(),
        reasoning: (reasoning.effort.is_some() || reasoning.summary.is_some()).then_some(reasoning),
        max_output_tokens: request.limits.max_output_tokens,
        store: false,
        stream: true,
    };
    written(&body, redactor)
}

const fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Max => "max",
    }
}

/// The input items one conversation message becomes. A user's text and
/// images are one message; each tool result is an output item of its own.
/// A reply keeps its order: its text runs as assistant messages, each with
/// the phase its marker gave, its calls as call items and its reasoning
/// items verbatim. Reasoning summaries and other protocols' state are
/// never sent.
fn items<'a>(message: &'a Message, out: &mut Vec<Item<'a>>) -> Result<(), RequestError> {
    match message.role {
        MessageRole::User => {
            let parts: Vec<Part<'a>> = message
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(Part::InputText { text }),
                    ContentBlock::Image { kind, data } => Some(Part::InputImage {
                        image_url: format!("data:{};base64,{data}", kind.media_type()),
                    }),
                    _ => None,
                })
                .collect();
            if !parts.is_empty() {
                out.push(Item::Message {
                    role: "user",
                    content: Content::Parts(parts),
                    phase: None,
                });
            }
        }
        MessageRole::Tool => out.extend(message.content.iter().filter_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id, text, ..
            } => Some(Item::FunctionCallOutput {
                call_id: tool_use_id,
                output: text,
            }),
            _ => None,
        })),
        MessageRole::Assistant => reply(message, out)?,
    }
    Ok(())
}

/// The items of one reply, in the order its blocks came.
fn reply<'a>(message: &'a Message, out: &mut Vec<Item<'a>>) -> Result<(), RequestError> {
    let mut text: Option<Cow<'a, str>> = None;
    let mut phase = None;
    for block in &message.content {
        match block {
            ContentBlock::Text { text: more } => match &mut text {
                Some(held) => held.to_mut().push_str(more),
                None => text = Some(Cow::Borrowed(more)),
            },
            ContentBlock::ToolUse { id, name, args, .. } => {
                flush(&mut text, &mut phase, out);
                out.push(Item::FunctionCall {
                    call_id: id,
                    name,
                    arguments: json(args)?,
                });
            }
            ContentBlock::Opaque {
                protocol: Protocol::OpenAiResponses,
                payload,
                ..
            } => {
                flush(&mut text, &mut phase, out);
                match payload.get("type").and_then(Value::as_str) {
                    Some(PHASE) => phase = payload.get("phase"),
                    _ => out.push(Item::Verbatim(payload)),
                }
            }
            ContentBlock::ToolResult { .. }
            | ContentBlock::Image { .. }
            | ContentBlock::ReasoningSummary { .. }
            | ContentBlock::Opaque { .. } => {}
        }
    }
    flush(&mut text, &mut phase, out);
    Ok(())
}

/// Ends the reply's text so far as one assistant message, with the phase
/// held for it.
fn flush<'a>(
    text: &mut Option<Cow<'a, str>>,
    phase: &mut Option<&'a Value>,
    out: &mut Vec<Item<'a>>,
) {
    let phase = phase.take();
    if let Some(text) = text.take().filter(|text| !text.is_empty()) {
        out.push(Item::Message {
            role: "assistant",
            content: Content::Text(text),
            phase,
        });
    }
}

#[cfg(test)]
mod tests;
