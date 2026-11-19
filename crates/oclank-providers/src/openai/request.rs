//! The chat-completions request body: written through a bounded writer, so
//! a body past its cap is refused before it exists in full, then with the
//! configured keys replaced.

use std::borrow::Cow;

use oclank_core::provider::{Cache, ContentBlock, Message, MessageRole, ModelRequest, ToolChoice};
use oclank_core::record::{Effort, JsonObject};
use oclank_core::redact::Redactor;
use serde::Serialize;

use super::{Dialect, ReasoningParam};
use crate::body::{Budget, RequestError, written};

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<&'static str>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ReasoningObject>,
    /// OpenRouter's one marker that caches the prompt for a model whose
    /// endpoint caches only when asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

#[derive(Serialize)]
struct CacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct ReasoningObject {
    effort: &'static str,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'static str,
    /// Null for an assistant message that only calls tools.
    content: Option<Content<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<WireCall<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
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
    Text { text: &'a str },
    ImageUrl { image_url: ImageUrl },
}

#[derive(Serialize)]
struct ImageUrl {
    /// A `data:` URL holding the image.
    url: String,
}

#[derive(Serialize)]
struct WireCall<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunctionCall<'a>,
}

#[derive(Serialize)]
struct WireFunctionCall<'a> {
    name: &'a str,
    /// The arguments as a JSON string, as the protocol carries them.
    arguments: String,
}

#[derive(Serialize)]
struct WireTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunction<'a>,
}

#[derive(Serialize)]
struct WireFunction<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a JsonObject,
}

/// The body of `request` in `dialect`, with every key `redactor` holds
/// replaced.
///
/// # Errors
///
/// Returns [`RequestError::Unsupported`] for an image, which this adapter
/// does not send, and [`RequestError::Refused`] for a body past
/// [`MAX_REQUEST_BYTES`](crate::body::MAX_REQUEST_BYTES).
pub fn body(
    request: &ModelRequest,
    dialect: Dialect,
    cache: Cache,
    redactor: &Redactor,
) -> Result<Vec<u8>, RequestError> {
    let mut budget = Budget::new();
    let system_len = request.system.iter().map(|block| block.text.len()).sum();
    budget.take(system_len)?;
    let system: String = request
        .system
        .iter()
        .map(|block| block.text.as_str())
        .collect();
    let mut messages = Vec::with_capacity(request.messages.len() + 1);
    if !system.is_empty() {
        messages.push(WireMessage {
            role: "system",
            content: Some(Content::Text(Cow::Borrowed(&system))),
            tool_calls: Vec::new(),
            tool_call_id: None,
        });
    }
    for message in &request.messages {
        wire_messages(message, &mut messages, &mut budget)?;
    }
    let effort = request.effort.map(effort_name);
    let tools = request.tools.iter().map(|tool| WireTool {
        kind: "function",
        function: WireFunction {
            name: &tool.name,
            description: &tool.description,
            parameters: &tool.parameters,
        },
    });
    let body = Body {
        model: request.model.model.as_str(),
        messages,
        tool_choice: (!request.tools.is_empty()).then(|| choice(request.tool_choice)),
        tools: tools.collect(),
        stream: true,
        stream_options: dialect.usage_include.then_some(StreamOptions {
            include_usage: true,
        }),
        // Reasoning tokens count within the completion tokens.
        max_tokens: (!dialect.max_completion_tokens).then_some(request.limits.max_output_tokens),
        max_completion_tokens: dialect
            .max_completion_tokens
            .then_some(request.limits.max_output_tokens),
        reasoning_effort: effort
            .filter(|_| dialect.reasoning_param == ReasoningParam::ReasoningEffort),
        reasoning: effort
            .filter(|_| dialect.reasoning_param == ReasoningParam::ReasoningObject)
            .map(|effort| ReasoningObject { effort }),
        cache_control: (cache == Cache::Requested).then_some(CacheControl { kind: "ephemeral" }),
    };
    written(&body, redactor)
}

/// `Max` asks for the most the protocol names.
const fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High | Effort::Max => "high",
    }
}

const fn choice(choice: ToolChoice) -> &'static str {
    match choice {
        ToolChoice::Auto => "auto",
        ToolChoice::None => "none",
    }
}

/// The wire messages one conversation message becomes: tool results each a
/// `tool` message of their own, and a user's images as data URLs beside
/// the text. Reasoning summaries are never sent back, and this adapter
/// produces no provider state of its own, so opaque blocks are left out
/// too.
fn wire_messages<'a>(
    message: &'a Message,
    out: &mut Vec<WireMessage<'a>>,
    budget: &mut Budget,
) -> Result<(), RequestError> {
    let mut parts = Vec::new();
    let mut calls = Vec::new();
    for block in &message.content {
        match block {
            ContentBlock::Text { text } => parts.push(Part::Text { text }),
            ContentBlock::Image { kind, data } => {
                let url = format!("data:{};base64,{data}", kind.media_type());
                budget.take(url.len())?;
                parts.push(Part::ImageUrl {
                    image_url: ImageUrl { url },
                });
            }
            ContentBlock::ToolUse { id, name, args, .. } => calls.push(WireCall {
                id,
                kind: "function",
                function: WireFunctionCall {
                    name,
                    arguments: budget.arguments(args)?,
                },
            }),
            ContentBlock::ToolResult {
                tool_use_id, text, ..
            } => out.push(WireMessage {
                role: "tool",
                content: Some(Content::Text(Cow::Borrowed(text))),
                tool_calls: Vec::new(),
                tool_call_id: Some(tool_use_id),
            }),
            ContentBlock::ReasoningSummary { .. } | ContentBlock::Opaque { .. } => {}
        }
    }
    let role = match message.role {
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => return Ok(()),
    };
    if parts.is_empty() && calls.is_empty() {
        return Ok(());
    }
    let content = if message.role == MessageRole::Assistant {
        assistant_text(&parts, budget)?
    } else if let [Part::Text { text }] = parts[..] {
        Some(Content::Text(Cow::Borrowed(text)))
    } else {
        Some(Content::Parts(parts))
    };
    out.push(WireMessage {
        role,
        content,
        tool_calls: calls,
        tool_call_id: None,
    });
    Ok(())
}

/// An assistant message's text, as one string: `None` for one that only
/// calls tools.
fn assistant_text<'a>(
    parts: &[Part<'a>],
    budget: &mut Budget,
) -> Result<Option<Content<'a>>, RequestError> {
    let texts: Vec<&'a str> = parts
        .iter()
        .filter_map(|part| match part {
            Part::Text { text } => Some(*text),
            Part::ImageUrl { .. } => None,
        })
        .collect();
    Ok(match texts[..] {
        [] => None,
        [text] => Some(Content::Text(Cow::Borrowed(text))),
        _ => {
            budget.take(texts.iter().map(|text| text.len()).sum())?;
            Some(Content::Text(Cow::Owned(texts.concat())))
        }
    })
}

#[cfg(test)]
mod tests;
