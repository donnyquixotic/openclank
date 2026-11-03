//! The chat-completions request body: written through a bounded writer, so
//! a body past its cap is refused before it exists in full, then screened
//! for credentials as held and with its escapes decoded once.

use std::borrow::Cow;
use std::io;

use oclank_core::provider::{
    ContentBlock, Message, MessageRole, ModelRequest, ProviderError, RefusedReason, ToolChoice,
    hides_credential,
};
use oclank_core::record::{Effort, JsonObject};
use oclank_core::redact::Redactor;
use serde::Serialize;

use super::{Dialect, ReasoningParam};

/// The most bytes a request body may take.
pub const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<WireChoice<'a>>,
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
    Parts(Vec<TextPart<'a>>),
}

#[derive(Serialize)]
struct TextPart<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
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

#[derive(Serialize)]
#[serde(untagged)]
enum WireChoice<'a> {
    Mode(&'static str),
    Named {
        #[serde(rename = "type")]
        kind: &'static str,
        function: NamedFunction<'a>,
    },
}

#[derive(Serialize)]
struct NamedFunction<'a> {
    name: &'a str,
}

/// Why a request was not built; nothing was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RequestError {
    /// The body passes its bound or carries a credential.
    #[error("the request was refused before it was sent: {0:?}")]
    Refused(RefusedReason),
    /// The request holds something this adapter cannot send.
    #[error("the adapter cannot send {0}")]
    Unsupported(&'static str),
}

impl From<RequestError> for ProviderError {
    fn from(error: RequestError) -> Self {
        match error {
            RequestError::Refused(reason) => Self::Refused { reason },
            RequestError::Unsupported(capability) => Self::Unsupported {
                capability: capability.to_owned(),
            },
        }
    }
}

/// The body of `request`, with `output_limit` as its output bound, in
/// `dialect`.
///
/// # Errors
///
/// Returns [`RequestError::Unsupported`] for an image, which this adapter
/// does not send yet, and [`RequestError::Refused`] for a body past
/// [`MAX_REQUEST_BYTES`] or one that carries a known credential value or a
/// credential pattern in either checked form.
pub fn body(
    request: &ModelRequest,
    dialect: Dialect,
    output_limit: u32,
    redactor: &Redactor,
) -> Result<Vec<u8>, RequestError> {
    let mut budget = Budget {
        left: MAX_REQUEST_BYTES,
    };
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
        wire_messages(message, &mut messages, &mut budget, redactor)?;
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
        model: &request.model.model.0,
        messages,
        tool_choice: (!request.tools.is_empty()).then(|| choice(&request.tool_choice)),
        tools: tools.collect(),
        stream: true,
        stream_options: dialect.usage_include.then_some(StreamOptions {
            include_usage: true,
        }),
        max_tokens: (!dialect.max_completion_tokens).then_some(output_limit),
        max_completion_tokens: dialect.max_completion_tokens.then_some(output_limit),
        reasoning_effort: effort
            .filter(|_| dialect.reasoning_param == ReasoningParam::ReasoningEffort),
        reasoning: effort
            .filter(|_| dialect.reasoning_param == ReasoningParam::ReasoningObject)
            .map(|effort| ReasoningObject { effort }),
    };
    let mut writer = Bounded::new(MAX_REQUEST_BYTES);
    // Borrowed strings and maps serialize without fail; the writer's bound is
    // the one failure left.
    serde_json::to_writer(&mut writer, &body)
        .map_err(|_| refused(RefusedReason::RequestTooLarge))?;
    let text =
        std::str::from_utf8(&writer.bytes).map_err(|_| refused(RefusedReason::RequestTooLarge))?;
    if hides_credential(redactor, text) {
        return Err(refused(RefusedReason::CredentialInRequest));
    }
    Ok(writer.bytes)
}

const fn refused(reason: RefusedReason) -> RequestError {
    RequestError::Refused(reason)
}

/// `Max` asks for the most the protocol names.
const fn effort_name(effort: Effort) -> &'static str {
    match effort {
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High | Effort::Max => "high",
    }
}

fn choice(choice: &ToolChoice) -> WireChoice<'_> {
    match choice {
        ToolChoice::Auto => WireChoice::Mode("auto"),
        ToolChoice::None => WireChoice::Mode("none"),
        ToolChoice::Required => WireChoice::Mode("required"),
        ToolChoice::Named(name) => WireChoice::Named {
            kind: "function",
            function: NamedFunction { name },
        },
    }
}

/// The wire messages one conversation message becomes: tool results each a
/// `tool` message of their own. Reasoning summaries are never sent back, and
/// provider state from this protocol is not produced by this adapter yet, so
/// opaque blocks are left out too.
fn wire_messages<'a>(
    message: &'a Message,
    out: &mut Vec<WireMessage<'a>>,
    budget: &mut Budget,
    redactor: &Redactor,
) -> Result<(), RequestError> {
    let mut texts = Vec::new();
    let mut calls = Vec::new();
    for block in &message.content {
        match block {
            ContentBlock::Text { text } => texts.push(text.as_str()),
            ContentBlock::Image { .. } => {
                return Err(RequestError::Unsupported(
                    "images in the openai_compatible adapter",
                ));
            }
            ContentBlock::ToolUse { id, name, args, .. } => calls.push(WireCall {
                id,
                kind: "function",
                function: WireFunctionCall {
                    name,
                    // A map with string keys always serializes.
                    arguments: screened_arguments(budget.arguments(args)?, redactor)?,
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
    if texts.is_empty() && calls.is_empty() {
        return Ok(());
    }
    let content = match (role, &texts[..]) {
        ("assistant", []) => None,
        (_, [text]) => Some(Content::Text(Cow::Borrowed(text))),
        ("assistant", _) => {
            budget.take(texts.iter().map(|text| text.len()).sum())?;
            Some(Content::Text(Cow::Owned(texts.concat())))
        }
        _ => Some(Content::Parts(
            texts
                .iter()
                .map(|text| TextPart { kind: "text", text })
                .collect(),
        )),
    };
    out.push(WireMessage {
        role,
        content,
        tool_calls: calls,
        tool_call_id: None,
    });
    Ok(())
}

/// A call's arguments as they are embedded, checked in both forms first: the
/// body escapes them once more, which can hide a known value from a check of
/// the whole body.
fn screened_arguments(arguments: String, redactor: &Redactor) -> Result<String, RequestError> {
    if hides_credential(redactor, &arguments) {
        return Err(refused(RefusedReason::CredentialInRequest));
    }
    Ok(arguments)
}

/// What the strings a body is built from may still allocate, so preparing a
/// request cannot take much more memory than the body itself may.
struct Budget {
    left: usize,
}

impl Budget {
    fn take(&mut self, bytes: usize) -> Result<(), RequestError> {
        self.left = self
            .left
            .checked_sub(bytes)
            .ok_or(RequestError::Refused(RefusedReason::RequestTooLarge))?;
        Ok(())
    }

    /// A call's arguments as the JSON string the protocol carries, written
    /// within what is left.
    fn arguments(&mut self, args: &JsonObject) -> Result<String, RequestError> {
        let mut writer = Bounded::new(self.left);
        // Only the bound can fail a map with string keys.
        serde_json::to_writer(&mut writer, args)
            .map_err(|_| RequestError::Refused(RefusedReason::RequestTooLarge))?;
        self.take(writer.bytes.len())?;
        String::from_utf8(writer.bytes)
            .map_err(|_| RequestError::Refused(RefusedReason::RequestTooLarge))
    }
}

/// A writer that refuses to grow past its limit.
struct Bounded {
    bytes: Vec<u8>,
    limit: usize,
}

impl Bounded {
    const fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }
}

impl io::Write for Bounded {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + buf.len() > self.limit {
            return Err(io::Error::other("the request passes its bound"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
