//! Messages stream events into the engine's stream events, in wire order.
//! Text and tool calls stream as they arrive; a thinking block streams its
//! text as reasoning and is kept whole, signature and all, to be sent back
//! exactly. Blocks and deltas of kinds this adapter never asks for are
//! passed over. The decoder enforces the wire's own order; the assembler
//! decides dispositions, bounds the content and redacts it.

use std::collections::BTreeMap;

use oclank_core::provider::{
    ContentBlock, InvalidReason, MAX_OPAQUE_BYTES, PendingUsage, Protocol, StopReason, StreamEvent,
    UsageSeen,
};
use serde::Deserialize;
use serde_json::json;

use crate::exchange::Decode;
use crate::sse::Frame;

/// One stream event; every field the decoder does not read is ignored.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Event {
    MessageStart {
        message: Started,
    },
    ContentBlockStart {
        index: u32,
        content_block: BlockStart,
    },
    ContentBlockDelta {
        index: u32,
        delta: Delta,
    },
    ContentBlockStop {
        index: u32,
    },
    MessageDelta {
        delta: MessageDelta,
        #[serde(default)]
        usage: Option<WireUsage>,
    },
    MessageStop,
    Ping,
    /// An error inside a successful response, which breaks the stream.
    Error,
    #[serde(other)]
    Unknown,
}

#[derive(Deserialize)]
struct Started {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum BlockStart {
    Text {
        #[serde(default)]
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
    },
    Thinking {
        #[serde(default)]
        thinking: String,
        #[serde(default)]
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Delta {
    #[serde(rename = "text_delta")]
    Text { text: String },
    #[serde(rename = "input_json_delta")]
    InputJson { partial_json: String },
    #[serde(rename = "thinking_delta")]
    Thinking { thinking: String },
    #[serde(rename = "signature_delta")]
    Signature { signature: String },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct MessageDelta {
    #[serde(default)]
    stop_reason: Option<String>,
}

/// Token counts as the wire reports them: cumulative, each one absent
/// until reported. The input count excludes the tokens read from and
/// written to a cache.
#[derive(Clone, Copy, Default, Deserialize)]
struct WireUsage {
    #[serde(default, rename = "input_tokens")]
    input: Option<u64>,
    #[serde(default, rename = "output_tokens")]
    output: Option<u64>,
    #[serde(default, rename = "cache_read_input_tokens")]
    cache_read: Option<u64>,
    #[serde(default, rename = "cache_creation_input_tokens")]
    cache_write: Option<u64>,
}

impl WireUsage {
    /// These counts with each one `later` reports replacing it.
    fn updated(self, later: Self) -> Self {
        Self {
            input: later.input.or(self.input),
            output: later.output.or(self.output),
            cache_read: later.cache_read.or(self.cache_read),
            cache_write: later.cache_write.or(self.cache_write),
        }
    }

    const fn pending(self) -> PendingUsage {
        PendingUsage {
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
        }
    }
}

/// A content block that has started and not yet stopped.
enum Open {
    Text,
    Tool,
    /// Kept whole to be sent back.
    Thinking {
        thinking: String,
        signature: String,
    },
    Redacted(String),
    /// Of a kind this adapter never asks for.
    Passed,
}

/// Decodes one response.
#[derive(Default)]
pub(crate) struct Decoder {
    started: bool,
    open: BTreeMap<u32, Open>,
    /// Set by the stop reason, after which no content may come.
    stop: Option<StopReason>,
    done: bool,
    usage: Option<WireUsage>,
}

impl Decoder {
    fn event(&mut self, event: Event, events: &mut Vec<StreamEvent>) -> Result<(), InvalidReason> {
        match event {
            Event::MessageStart { message } => {
                if self.started {
                    return Err(InvalidReason::Protocol);
                }
                self.started = true;
                events.push(StreamEvent::Started {
                    response_id: message.id,
                });
                if let Some(usage) = message.usage {
                    self.usage(usage, events);
                }
                Ok(())
            }
            Event::Ping | Event::Unknown => Ok(()),
            Event::Error => Err(InvalidReason::Protocol),
            _ if !self.started => Err(InvalidReason::Protocol),
            Event::ContentBlockStart {
                index,
                content_block,
            } => self.start(index, content_block, events),
            Event::ContentBlockDelta { index, delta } => self.delta(index, delta, events),
            Event::ContentBlockStop { index } => self.stop_block(index, events),
            Event::MessageDelta { delta, usage } => {
                if let Some(reason) = delta.stop_reason {
                    if self.stop.is_some() {
                        return Err(InvalidReason::Protocol);
                    }
                    self.stop = Some(stop_reason(&reason));
                }
                if let Some(usage) = usage {
                    self.usage(usage, events);
                }
                Ok(())
            }
            Event::MessageStop => self.terminate(events),
        }
    }

    fn usage(&mut self, usage: WireUsage, events: &mut Vec<StreamEvent>) {
        let merged = self.usage.map_or(usage, |seen| seen.updated(usage));
        self.usage = Some(merged);
        events.push(StreamEvent::Usage {
            usage: merged.pending(),
            is_final: false,
        });
    }

    fn start(
        &mut self,
        index: u32,
        block: BlockStart,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), InvalidReason> {
        if self.stop.is_some() || self.open.contains_key(&index) {
            return Err(InvalidReason::Protocol);
        }
        let open = match block {
            BlockStart::Text { text } => {
                if !text.is_empty() {
                    events.push(StreamEvent::TextDelta(text));
                }
                Open::Text
            }
            BlockStart::ToolUse { id, name } => {
                events.push(StreamEvent::ToolCallStart { index, id, name });
                Open::Tool
            }
            BlockStart::Thinking {
                thinking,
                signature,
            } => {
                let mut open = Open::Thinking {
                    thinking: String::new(),
                    signature,
                };
                add_thinking(&mut open, thinking, events)?;
                open
            }
            BlockStart::RedactedThinking { data } => Open::Redacted(data),
            BlockStart::Other => Open::Passed,
        };
        self.open.insert(index, open);
        Ok(())
    }

    fn delta(
        &mut self,
        index: u32,
        delta: Delta,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), InvalidReason> {
        let open = self.open.get_mut(&index).ok_or(InvalidReason::Protocol)?;
        match (open, delta) {
            (Open::Text, Delta::Text { text }) => {
                if !text.is_empty() {
                    events.push(StreamEvent::TextDelta(text));
                }
            }
            (Open::Tool, Delta::InputJson { partial_json }) => {
                if !partial_json.is_empty() {
                    events.push(StreamEvent::ToolCallArgsDelta {
                        index,
                        text: partial_json,
                    });
                }
            }
            (open @ Open::Thinking { .. }, Delta::Thinking { thinking }) => {
                add_thinking(open, thinking, events)?;
            }
            (
                Open::Thinking {
                    thinking,
                    signature,
                },
                Delta::Signature { signature: more },
            ) => {
                if thinking.len() + signature.len() + more.len() > MAX_OPAQUE_BYTES {
                    return Err(InvalidReason::Oversized);
                }
                signature.push_str(&more);
            }
            (Open::Passed, _) => {}
            _ => return Err(InvalidReason::Protocol),
        }
        Ok(())
    }

    fn stop_block(
        &mut self,
        index: u32,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), InvalidReason> {
        let payload = match self.open.remove(&index).ok_or(InvalidReason::Protocol)? {
            Open::Text | Open::Passed => return Ok(()),
            Open::Tool => {
                events.push(StreamEvent::ToolCallEnd { index });
                return Ok(());
            }
            Open::Thinking {
                thinking,
                signature,
            } => json!({"type": "thinking", "thinking": thinking, "signature": signature}),
            Open::Redacted(data) => json!({"type": "redacted_thinking", "data": data}),
        };
        events.push(StreamEvent::Opaque(ContentBlock::Opaque {
            protocol: Protocol::AnthropicMessages,
            payload,
        }));
        Ok(())
    }

    /// Ends the response at `message_stop`: the stop, the final usage and
    /// `Done`, once every block has stopped. A response that gave no stop
    /// reason stops as `unspecified`.
    fn terminate(&mut self, events: &mut Vec<StreamEvent>) -> Result<(), InvalidReason> {
        if !self.open.is_empty() {
            return Err(InvalidReason::Protocol);
        }
        self.done = true;
        let stop = self
            .stop
            .take()
            .unwrap_or_else(|| StopReason::Other("unspecified".to_owned()));
        events.push(StreamEvent::Stop(stop));
        events.push(StreamEvent::Usage {
            usage: self.usage.map(WireUsage::pending).unwrap_or_default(),
            is_final: true,
        });
        events.push(StreamEvent::Done);
        Ok(())
    }
}

/// Adds `text` to a thinking block, streaming it as reasoning, within the
/// bound on what is kept to send back.
fn add_thinking(
    open: &mut Open,
    text: String,
    events: &mut Vec<StreamEvent>,
) -> Result<(), InvalidReason> {
    let Open::Thinking {
        thinking,
        signature,
    } = open
    else {
        return Err(InvalidReason::Protocol);
    };
    if thinking.len() + signature.len() + text.len() > MAX_OPAQUE_BYTES {
        return Err(InvalidReason::Oversized);
    }
    if !text.is_empty() {
        thinking.push_str(&text);
        events.push(StreamEvent::ReasoningDelta(text));
    }
    Ok(())
}

fn stop_reason(reason: &str) -> StopReason {
    match reason {
        "end_turn" | "stop_sequence" => StopReason::End,
        "tool_use" => StopReason::ToolUse,
        "max_tokens" => StopReason::MaxTokens,
        "refusal" => StopReason::Refusal,
        other => StopReason::Other(other.to_owned()),
    }
}

/// A frame breaks the protocol when it is not a JSON event or is an error,
/// comes before `message_start` or repeats it, starts a block at an open
/// index or after the stop, gives a block a delta of another kind or one
/// that never started, gives a second stop reason, or stops the message
/// with a block open; a thinking block past its bound is oversized.
impl Decode for Decoder {
    fn frame(&mut self, frame: Frame) -> Result<Vec<StreamEvent>, InvalidReason> {
        let Frame::Data(text) = frame else {
            return Err(InvalidReason::Protocol);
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
