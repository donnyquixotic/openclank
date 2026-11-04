//! Chat-completions chunks into stream events, in wire order. The decoder
//! translates and enforces the wire's own rules; the assembler decides
//! dispositions, bounds the content and redacts it.

use std::collections::BTreeMap;
use std::mem;

use oclank_core::provider::{
    InvalidReason, MAX_ARGS_BYTES, MAX_CALLS, PendingUsage, StopReason, StreamEvent, UsageSeen,
};
use serde::Deserialize;

use super::ReasoningField;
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
    error: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    index: u32,
    #[serde(default)]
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
    #[serde(default)]
    tool_calls: Vec<CallDelta>,
}

#[derive(Deserialize)]
struct CallDelta {
    index: u32,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: FunctionDelta,
}

#[derive(Default, Deserialize)]
struct FunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
struct WireUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    #[serde(default)]
    total_tokens: Option<u64>,
    #[serde(default)]
    prompt_tokens_details: Option<PromptDetails>,
}

#[derive(Clone, Copy, Deserialize)]
struct PromptDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
}

impl WireUsage {
    /// The prompt tokens read from a cache, if the chunk says.
    fn cached_tokens(self) -> Option<u64> {
        self.prompt_tokens_details
            .and_then(|details| details.cached_tokens)
    }

    /// These counts with each one `later` reports replacing it: the counts
    /// are cumulative, and a chunk may report only some of them.
    fn updated(self, later: Self) -> Self {
        Self {
            prompt_tokens: later.prompt_tokens.or(self.prompt_tokens),
            completion_tokens: later.completion_tokens.or(self.completion_tokens),
            total_tokens: later.total_tokens.or(self.total_tokens),
            prompt_tokens_details: later.cached_tokens().or_else(|| self.cached_tokens()).map(
                |cached_tokens| PromptDetails {
                    cached_tokens: Some(cached_tokens),
                },
            ),
        }
    }

    /// The counts as fresh input, output, cache reads and cache writes.
    /// Input and output are left unknown when
    /// a reported total disagrees with them, or the cached part exceeds the
    /// prompt, so such usage settles nothing.
    fn pending(self) -> PendingUsage {
        let cached = self.cached_tokens().unwrap_or(0);
        let consistent = match (self.prompt_tokens, self.completion_tokens) {
            (Some(prompt), Some(completion)) => {
                cached <= prompt
                    && self
                        .total_tokens
                        .is_none_or(|total| prompt.checked_add(completion) == Some(total))
            }
            _ => false,
        };
        PendingUsage {
            input: self
                .prompt_tokens
                .filter(|_| consistent)
                .map(|prompt| prompt - cached),
            output: self.completion_tokens.filter(|_| consistent),
            cache_read: Some(cached),
            cache_write: Some(0),
        }
    }
}

/// A call's identity, and whether it has started.
#[derive(Default)]
struct Call {
    id: Option<String>,
    name: Option<String>,
    args: Args,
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
            usage: None,
        }
    }

    /// The usage seen so far, as progress: what a failure of the stream
    /// carries.
    #[must_use]
    pub fn usage_seen(&self) -> UsageSeen {
        UsageSeen {
            final_usage: None,
            progress: self.usage.map(WireUsage::pending),
        }
    }

    /// The events one frame stands for.
    ///
    /// # Errors
    ///
    /// Returns why the stream broke the protocol: a frame after `[DONE]`, a
    /// chunk that is not JSON or carries an error, content after the finish
    /// reason, a second finish reason that differs from the first, a call
    /// that never named itself, or
    /// argument text past its bound before its call could start.
    pub fn frame(&mut self, frame: Frame) -> Result<Vec<StreamEvent>, InvalidReason> {
        if self.done {
            return Err(InvalidReason::DataAfterDone);
        }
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

    /// Whether `[DONE]` was decoded, after which nothing can change the
    /// response.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.done
    }

    /// Checks that the stream reached `[DONE]` before it ended.
    ///
    /// # Errors
    ///
    /// Returns `EofBeforeDone` when it did not.
    pub const fn end(&self) -> Result<(), InvalidReason> {
        if self.done {
            Ok(())
        } else {
            Err(InvalidReason::EofBeforeDone)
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
        let index = delta.index;
        // Calls that never name themselves never reach the assembler's count.
        if self.calls.len() >= MAX_CALLS && !self.calls.contains_key(&index) {
            return Err(InvalidReason::Oversized);
        }
        let call = self.calls.entry(index).or_default();
        let changed = (delta.id.is_some() && delta.id != call.id)
            || (delta.function.name.is_some() && delta.function.name != call.name);
        if let Some(id) = delta.id {
            call.id = Some(id);
        }
        if let Some(name) = delta.function.name {
            call.name = Some(name);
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

    fn close_calls(&mut self, events: &mut Vec<StreamEvent>) -> Result<(), InvalidReason> {
        for (&index, call) in &self.calls {
            if let Args::Waiting(_) = call.args {
                return Err(InvalidReason::Protocol);
            }
            events.push(StreamEvent::ToolCallEnd { index });
        }
        self.calls.clear();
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

#[cfg(test)]
mod tests;
