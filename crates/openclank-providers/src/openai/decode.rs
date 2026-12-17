//! Chat-completions chunks into stream events, in wire order. The decoder
//! translates and enforces the wire's own rules; the assembler decides
//! dispositions, bounds the content and redacts it.

use std::collections::BTreeMap;
use std::mem;

use openclank_core::provider::{
    ContentBlock, InvalidReason, MAX_ARGS_BYTES, PendingUsage, Protocol, StopReason, StreamEvent,
    UsageSeen,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::ReasoningField;
use crate::exchange::{Broken, Decode};
use crate::sse::Frame;

/// One streamed chunk; every field the decoder does not read is ignored.
#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<WireUsage>,
    /// An error inside a successful response, which breaks the stream.
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    index: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    delta: Delta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    refusal: Option<String>,
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    tool_calls: Vec<CallDelta>,
}

#[derive(Deserialize)]
struct CallDelta {
    /// Left out by Google's address, which sends each call whole.
    #[serde(default)]
    index: Option<u32>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    function: FunctionDelta,
    /// Provider state for the call, such as Gemini's thought signature.
    #[serde(default)]
    extra_content: Option<Value>,
}

#[derive(Default, Deserialize)]
struct FunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// A field an endpoint may send as `null` as well as leave out, read as its
/// default either way: some OpenAI-compatible servers write every unset
/// field.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

#[derive(Clone, Copy, Deserialize)]
struct WireUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    /// Over the other two by the thinking tokens Google bills as output
    /// and leaves out of `completion_tokens`.
    #[serde(default)]
    total_tokens: Option<u64>,
    #[serde(default)]
    prompt_tokens_details: Option<PromptDetails>,
}

#[derive(Clone, Copy, Deserialize)]
struct PromptDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
    /// OpenRouter's count of prompt tokens written to a cache.
    #[serde(default)]
    cache_write_tokens: Option<u64>,
}

impl WireUsage {
    /// The prompt tokens read from a cache, if the chunk says.
    fn cached_tokens(self) -> Option<u64> {
        self.prompt_tokens_details
            .and_then(|details| details.cached_tokens)
    }

    /// The prompt tokens written to a cache, if the chunk says.
    fn cache_write_tokens(self) -> Option<u64> {
        self.prompt_tokens_details
            .and_then(|details| details.cache_write_tokens)
    }

    /// These counts with each one `later` reports replacing it: the counts
    /// are cumulative, and a chunk may report only some of them.
    fn updated(self, later: Self) -> Self {
        Self {
            prompt_tokens: later.prompt_tokens.or(self.prompt_tokens),
            completion_tokens: later.completion_tokens.or(self.completion_tokens),
            total_tokens: later.total_tokens.or(self.total_tokens),
            prompt_tokens_details: Some(PromptDetails {
                cached_tokens: later.cached_tokens().or_else(|| self.cached_tokens()),
                cache_write_tokens: later
                    .cache_write_tokens()
                    .or_else(|| self.cache_write_tokens()),
            }),
        }
    }

    /// The counts as fresh input, output, cache reads and cache writes,
    /// each as far as the chunks reported it; the prompt count includes the
    /// tokens read from and written to a cache.
    fn pending(self) -> PendingUsage {
        let cached = self.cached_tokens().unwrap_or(0);
        let written = self.cache_write_tokens().unwrap_or(0);
        PendingUsage {
            input: self
                .prompt_tokens
                .map(|prompt| prompt.saturating_sub(cached).saturating_sub(written)),
            output: self.completion_tokens.map(|completion| {
                let counted = self.prompt_tokens.unwrap_or(0).saturating_add(completion);
                completion.saturating_add(
                    self.total_tokens
                        .map_or(0, |total| total.saturating_sub(counted)),
                )
            }),
            cache_read: Some(cached),
            cache_write: Some(written),
        }
    }
}

/// A call's identity, whether it has started, and its provider state.
#[derive(Default)]
struct Call {
    id: Option<String>,
    name: Option<String>,
    args: Args,
    extra_content: Option<Value>,
}

/// Where a call's argument text goes.
enum Args {
    /// Held, as it arrived, until the call has both an id and a name.
    Waiting(String),
    /// Sent on as it arrives, the call having started.
    Started,
}

impl Default for Args {
    fn default() -> Self {
        Self::Waiting(String::new())
    }
}

/// Decodes one response.
pub struct Decoder {
    reasoning_field: ReasoningField,
    started: bool,
    /// Set by the first `finish_reason`.
    stop: Option<StopReason>,
    /// The first `finish_reason` as it arrived.
    finish_reason: Option<String>,
    refusal: bool,
    done: bool,
    calls: BTreeMap<u32, Call>,
    /// The reasoning text an endpoint that streams it as
    /// `reasoning_content` wants back.
    reasoning_content: String,
    usage: Option<WireUsage>,
}

impl Decoder {
    /// A decoder for an endpoint that sends reasoning in `reasoning_field`.
    #[must_use]
    pub const fn new(reasoning_field: ReasoningField) -> Self {
        Self {
            reasoning_field,
            started: false,
            stop: None,
            finish_reason: None,
            refusal: false,
            done: false,
            calls: BTreeMap::new(),
            reasoning_content: String::new(),
            usage: None,
        }
    }

    fn chunk(&mut self, chunk: Chunk, events: &mut Vec<StreamEvent>) -> Result<(), InvalidReason> {
        if chunk.error.is_some() {
            return Err(InvalidReason::Protocol);
        }
        self.start(chunk.id, events);
        // Extra choices are ignored: `n` is never sent.
        if let Some(choice) = chunk.choices.into_iter().find(|choice| choice.index == 0) {
            self.choice(choice, events)?;
        }
        if let Some(usage) = chunk.usage {
            let merged = self.usage.map_or(usage, |seen| seen.updated(usage));
            self.usage = Some(merged);
            events.push(StreamEvent::Usage {
                usage: merged.pending(),
                is_final: false,
            });
        }
        Ok(())
    }

    fn start(&mut self, response_id: Option<String>, events: &mut Vec<StreamEvent>) {
        if !self.started {
            self.started = true;
            events.push(StreamEvent::Started { response_id });
        }
    }

    fn choice(
        &mut self,
        choice: Choice,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), InvalidReason> {
        let delta = choice.delta;
        let reasoning = match self.reasoning_field {
            ReasoningField::Reasoning => delta.reasoning,
            ReasoningField::ReasoningContent => delta.reasoning_content,
            ReasoningField::None => None,
        };
        // Any refusal counts, an empty one included, since one makes the
        // stop a refusal.
        let carries = [&delta.content, &reasoning]
            .iter()
            .any(|text| text.as_deref().is_some_and(|text| !text.is_empty()))
            || delta.refusal.is_some()
            || !delta.tool_calls.is_empty();
        if self.stop.is_some() && carries {
            return Err(InvalidReason::Protocol);
        }
        if let Some(text) = reasoning.filter(|text| !text.is_empty()) {
            if self.reasoning_field == ReasoningField::ReasoningContent {
                self.reasoning_content.push_str(&text);
            }
            events.push(StreamEvent::ReasoningDelta(text));
        }
        if let Some(text) = delta.content.filter(|text| !text.is_empty()) {
            events.push(StreamEvent::TextDelta(text));
        }
        if let Some(text) = delta.refusal {
            self.refusal = true;
            if !text.is_empty() {
                events.push(StreamEvent::TextDelta(text));
            }
        }
        for call in delta.tool_calls {
            self.call(call, events)?;
        }
        match choice.finish_reason.filter(|reason| !reason.is_empty()) {
            // OpenRouter repeats the finish reason on its usage chunk; the
            // same reason again, with nothing else, changes nothing.
            Some(reason) if self.finish_reason.as_ref() == Some(&reason) => Ok(()),
            Some(_) if self.stop.is_some() => Err(InvalidReason::Protocol),
            Some(reason) => self.finish(reason, events),
            None => Ok(()),
        }
    }

    /// Starts a call once it has both an id and a name, and again whenever
    /// a later delta changes either, so a conflicting identity reaches the
    /// assembler's duplicate rule; argument text goes to its call.
    fn call(
        &mut self,
        delta: CallDelta,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), InvalidReason> {
        // Without an index, a new id starts the next call and anything else
        // continues the last.
        let index = match (delta.index, self.calls.last_key_value()) {
            (Some(index), _) => index,
            (None, Some((&last, call))) if delta.id.is_none() || delta.id == call.id => last,
            (None, Some((&last, _))) => last + 1,
            (None, None) => 0,
        };
        let call = self.calls.entry(index).or_default();
        let changed = (delta.id.is_some() && delta.id != call.id)
            || (delta.function.name.is_some() && delta.function.name != call.name);
        if let Some(id) = delta.id {
            call.id = Some(id);
        }
        if let Some(name) = delta.function.name {
            call.name = Some(name);
        }
        if delta.extra_content.is_some() {
            call.extra_content = delta.extra_content;
        }
        let arguments = delta.function.arguments.unwrap_or_default();
        if let (Some(id), Some(name)) = (&call.id, &call.name)
            && (changed || matches!(call.args, Args::Waiting(_)))
        {
            events.push(StreamEvent::ToolCallStart {
                index,
                id: id.clone(),
                name: name.clone(),
            });
            if let Args::Waiting(waiting) = mem::replace(&mut call.args, Args::Started)
                && !waiting.is_empty()
            {
                events.push(StreamEvent::ToolCallArgsDelta {
                    index,
                    text: waiting,
                });
            }
        }
        if arguments.is_empty() {
            return Ok(());
        }
        match &mut call.args {
            Args::Started => events.push(StreamEvent::ToolCallArgsDelta {
                index,
                text: arguments,
            }),
            Args::Waiting(waiting) if waiting.len() + arguments.len() > MAX_ARGS_BYTES => {
                return Err(InvalidReason::Oversized);
            }
            Args::Waiting(waiting) => waiting.push_str(&arguments),
        }
        Ok(())
    }

    /// Records the stop and closes every call, in index order.
    fn finish(
        &mut self,
        reason: String,
        events: &mut Vec<StreamEvent>,
    ) -> Result<(), InvalidReason> {
        self.stop = Some(self.stop_for(Some(&reason)));
        self.finish_reason = Some(reason);
        self.close_calls(events)
    }

    /// The stop a response ends with: a refusal whenever one streamed, and
    /// otherwise what `reason` names, `unspecified` when it gave none.
    fn stop_for(&self, reason: Option<&str>) -> StopReason {
        if self.refusal {
            return StopReason::Refusal;
        }
        match reason {
            Some("stop") => StopReason::End,
            Some("tool_calls") => StopReason::ToolUse,
            Some("length") => StopReason::MaxTokens,
            Some("content_filter") => StopReason::ContentFilter,
            Some(other) => StopReason::Other(other.to_owned()),
            None => StopReason::Other("unspecified".to_owned()),
        }
    }

    /// Ends the reply's content: every call, in index order, then the
    /// provider state the reply carries, its calls' included.
    fn close_calls(&mut self, events: &mut Vec<StreamEvent>) -> Result<(), InvalidReason> {
        let mut extra_content = Map::new();
        for (&index, call) in &mut self.calls {
            let (Args::Started, Some(id)) = (&call.args, &call.id) else {
                return Err(InvalidReason::Protocol);
            };
            if let Some(extra) = call.extra_content.take() {
                extra_content.insert(id.clone(), extra);
            }
            events.push(StreamEvent::ToolCallEnd { index });
        }
        self.calls.clear();
        let mut payload = Map::new();
        if !self.reasoning_content.is_empty() {
            let text = mem::take(&mut self.reasoning_content);
            payload.insert("reasoning_content".to_owned(), text.into());
        }
        if !extra_content.is_empty() {
            payload.insert("extra_content".to_owned(), extra_content.into());
        }
        if !payload.is_empty() {
            events.push(StreamEvent::Opaque(ContentBlock::Opaque {
                protocol: Protocol::OpenAiCompatible,
                payload: payload.into(),
                endpoint: None,
            }));
        }
        Ok(())
    }

    /// Ends the response at `[DONE]`: the stop, the final usage and `Done`,
    /// in that order and once. A response that gave no finish reason stops
    /// as `unspecified`, its calls closed first.
    fn terminate(&mut self, events: &mut Vec<StreamEvent>) -> Result<(), InvalidReason> {
        self.start(None, events);
        let stop = if let Some(stop) = self.stop.take() {
            stop
        } else {
            self.close_calls(events)?;
            self.stop_for(None)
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

/// A frame breaks the protocol when it is not JSON or carries an error,
/// brings content after the finish reason or a second finish reason that
/// differs from the first, or holds argument text past its bound before
/// its call could start; a call that never named itself breaks it at the
/// stop.
impl Decode for Decoder {
    fn frame(&mut self, frame: Frame) -> Result<Vec<StreamEvent>, Broken> {
        let mut events = Vec::new();
        match frame {
            Frame::Data(text) => {
                let chunk: Chunk =
                    serde_json::from_str(&text).map_err(|_| InvalidReason::Protocol)?;
                self.chunk(chunk, &mut events)?;
            }
            Frame::Done => self.terminate(&mut events)?,
        }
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
