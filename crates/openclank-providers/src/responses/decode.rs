//! Responses stream events into the engine's stream events, in wire order.
//! Text, refusals, reasoning summaries and function calls stream as they
//! arrive; each finished reasoning item is kept whole, to be sent back
//! exactly, and each message's phase is kept as a marker before its text.
//! A failure OpenAI reports inside the reply ends it as the status that
//! would have said the same. Events of kinds this adapter never asks for
//! are passed over.

use std::collections::BTreeSet;
use std::mem;

use openclank_core::provider::{
    ContentBlock, InvalidReason, PendingUsage, Protocol, StopReason, StreamEvent, UsageSeen,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::exchange::{Broken, Decode};
use crate::sse::Frame;

/// The `type` of the provider state that holds a message's phase.
pub(super) const PHASE: &str = "message_phase";

/// One stream event; every field the decoder does not read is ignored.
#[derive(Deserialize)]
#[serde(tag = "type")]
enum Event {
    #[serde(rename = "response.created")]
    Created { response: Response },
    #[serde(rename = "response.output_item.added")]
    ItemAdded { output_index: u32, item: Item },
    #[serde(rename = "response.output_item.done")]
    ItemDone { output_index: u32, item: Value },
    #[serde(rename = "response.output_text.delta")]
    TextDelta { delta: String },
    #[serde(rename = "response.refusal.delta")]
    RefusalDelta { delta: String },
    #[serde(rename = "response.reasoning_summary_part.added")]
    SummaryPart { summary_index: u32 },
    #[serde(rename = "response.reasoning_summary_text.delta")]
    SummaryDelta { delta: String },
    #[serde(rename = "response.function_call_arguments.delta")]
    ArgumentsDelta { output_index: u32, delta: String },
    #[serde(rename = "response.completed")]
    Completed { response: Response },
    #[serde(rename = "response.incomplete")]
    Incomplete { response: Response },
    #[serde(rename = "response.failed")]
    Failed { response: Response },
    #[serde(rename = "error")]
    Error {
        #[serde(default)]
        code: Option<String>,
        message: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    usage: Option<WireUsage>,
    #[serde(default)]
    incomplete_details: Option<Incomplete>,
    #[serde(default)]
    error: Option<ReportedError>,
}

#[derive(Deserialize)]
struct Incomplete {
    reason: String,
}

#[derive(Deserialize)]
struct ReportedError {
    #[serde(default)]
    code: Option<String>,
    message: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Item {
    Message {
        #[serde(default)]
        phase: Option<Value>,
    },
    FunctionCall {
        call_id: String,
        name: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Deserialize)]
struct WireUsage {
    input_tokens: u64,
    output_tokens: u64,
    #[serde(default)]
    input_tokens_details: Details,
}

#[derive(Clone, Copy, Default, Deserialize)]
struct Details {
    #[serde(default)]
    cached_tokens: u64,
    #[serde(default)]
    cache_write_tokens: u64,
}

impl WireUsage {
    /// The counts as fresh input, output, cache reads and cache writes; the
    /// input count includes the tokens read from and written to a cache.
    const fn pending(self) -> PendingUsage {
        let Details {
            cached_tokens,
            cache_write_tokens,
        } = self.input_tokens_details;
        PendingUsage {
            input: Some(
                self.input_tokens
                    .saturating_sub(cached_tokens)
                    .saturating_sub(cache_write_tokens),
            ),
            output: Some(self.output_tokens),
            cache_read: Some(cached_tokens),
            cache_write: Some(cache_write_tokens),
        }
    }
}

/// What the reply has held so far, which decides how it stops.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Held {
    #[default]
    Text,
    Calls,
    /// A refusal, whatever else came.
    Refusal,
}

/// Decodes one response.
#[derive(Default)]
pub(crate) struct Decoder {
    started: bool,
    /// The open calls, by their output index.
    calls: BTreeSet<u32>,
    held: Held,
    done: bool,
    usage: Option<WireUsage>,
}

impl Decoder {
    fn event(&mut self, event: Event, events: &mut Vec<StreamEvent>) -> Result<(), Broken> {
        if let Event::Created { response } = event {
            self.start(response.id, events);
            return Ok(());
        }
        self.start(None, events);
        match event {
            Event::Created { .. } | Event::Other => {}
            Event::ItemAdded { output_index, item } => self.added(output_index, item, events)?,
            Event::ItemDone { output_index, item } => self.finished(output_index, item, events),
            Event::TextDelta { delta } => push_text(events, delta, StreamEvent::TextDelta),
            Event::RefusalDelta { delta } => {
                self.held = Held::Refusal;
                push_text(events, delta, StreamEvent::TextDelta);
            }
            Event::SummaryPart { summary_index } => {
                if summary_index > 0 {
                    events.push(StreamEvent::ReasoningDelta("\n\n".to_owned()));
                }
            }
            Event::SummaryDelta { delta } => push_text(events, delta, StreamEvent::ReasoningDelta),
            Event::ArgumentsDelta {
                output_index,
                delta,
            } => {
                if !self.calls.contains(&output_index) {
                    return Err(InvalidReason::Protocol.into());
                }
                if !delta.is_empty() {
                    events.push(StreamEvent::ToolCallArgsDelta {
                        index: output_index,
                        text: delta,
                    });
                }
            }
            Event::Completed { response } => self.terminate(response, events)?,
            // A reply cut off inside a call ends it, as the stop says.
            Event::Incomplete { response } => {
                let open = mem::take(&mut self.calls);
                events.extend(
                    open.into_iter()
                        .map(|index| StreamEvent::ToolCallEnd { index }),
                );
                self.terminate(response, events)?;
            }
            Event::Failed { response } => {
                let error = response.error.ok_or(InvalidReason::Protocol)?;
                return Err(reported(error.code.as_deref(), error.message));
            }
            Event::Error { code, message } => return Err(reported(code.as_deref(), message)),
        }
        Ok(())
    }

    fn start(&mut self, response_id: Option<String>, events: &mut Vec<StreamEvent>) {
        if !self.started {
            self.started = true;
            events.push(StreamEvent::Started { response_id });
        }
    }

    fn added(
        &mut self,
        index: u32,
        item: Item,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), InvalidReason> {
        match item {
            Item::Message { phase: Some(phase) } => {
                events.push(opaque(json!({"type": PHASE, "phase": phase})));
            }
            Item::FunctionCall { call_id, name } => {
                if !self.calls.insert(index) {
                    return Err(InvalidReason::Protocol);
                }
                if self.held == Held::Text {
                    self.held = Held::Calls;
                }
                events.push(StreamEvent::ToolCallStart {
                    index,
                    id: call_id,
                    name,
                });
            }
            Item::Message { phase: None } | Item::Other => {}
        }
        Ok(())
    }

    /// Ends the item at `index`: a call closes, and a reasoning item is
    /// kept whole.
    fn finished(&mut self, index: u32, item: Value, events: &mut Vec<StreamEvent>) {
        if self.calls.remove(&index) {
            events.push(StreamEvent::ToolCallEnd { index });
        } else if item.get("type").and_then(Value::as_str) == Some("reasoning") {
            events.push(opaque(item));
        }
    }

    /// Ends the response: the stop, the final usage and `Done`. A call
    /// still open breaks the protocol.
    fn terminate(
        &mut self,
        response: Response,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), InvalidReason> {
        if !self.calls.is_empty() {
            return Err(InvalidReason::Protocol);
        }
        self.usage = response.usage;
        let stop = match (response.incomplete_details, self.held) {
            (Some(incomplete), _) => match incomplete.reason.as_str() {
                "max_output_tokens" => StopReason::MaxTokens,
                "content_filter" => StopReason::ContentFilter,
                other => StopReason::Other(other.to_owned()),
            },
            (None, Held::Refusal) => StopReason::Refusal,
            (None, Held::Calls) => StopReason::ToolUse,
            (None, Held::Text) => StopReason::End,
        };
        self.done = true;
        events.push(StreamEvent::Stop(stop));
        events.push(StreamEvent::Usage {
            usage: self.usage.map(WireUsage::pending).unwrap_or_default(),
            is_final: true,
        });
        events.push(StreamEvent::Done);
        Ok(())
    }
}

fn push_text(events: &mut Vec<StreamEvent>, text: String, event: fn(String) -> StreamEvent) {
    if !text.is_empty() {
        events.push(event(text));
    }
}

const fn opaque(payload: Value) -> StreamEvent {
    StreamEvent::Opaque(ContentBlock::Opaque {
        protocol: Protocol::OpenAiResponses,
        payload,
        endpoint: None,
    })
}

/// A failure OpenAI reported inside its reply, as the status that would
/// have said the same, so that it is retried as that status would be: a
/// rate limit as 429, an overload as 503, a server error, or one without a
/// code, as 500, and anything else, a spent quota included, as 400.
fn reported(code: Option<&str>, message: String) -> Broken {
    let code = match code {
        Some("rate_limit_exceeded" | "slow_down") => 429,
        Some("server_is_overloaded") => 503,
        Some("server_error") | None => 500,
        Some(_) => 400,
    };
    Broken::Reported { code, message }
}

/// A frame breaks the protocol when it is not a JSON event, is `[DONE]`
/// before the response ended, streams arguments for a call that isn't
/// open, opens a call twice at one index, or ends the response with a call
/// open.
impl Decode for Decoder {
    fn frame(&mut self, frame: Frame) -> Result<Vec<StreamEvent>, Broken> {
        let Frame::Data(text) = frame else {
            return Err(InvalidReason::EofBeforeDone.into());
        };
        let event: Event = serde_json::from_str(&text).map_err(|_| InvalidReason::Protocol)?;
        let mut events = Vec::new();
        self.event(event, &mut events)?;
        Ok(events)
    }

    fn is_done(&self) -> bool {
        self.done
    }

    fn end(&self) -> Result<(), InvalidReason> {
        if self.done {
            Ok(())
        } else {
            Err(InvalidReason::EofBeforeDone)
        }
    }

    fn usage_seen(&self) -> UsageSeen {
        UsageSeen(self.usage.map(WireUsage::pending))
    }
}

#[cfg(test)]
mod tests;
