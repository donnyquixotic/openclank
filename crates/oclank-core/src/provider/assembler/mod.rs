//! The `Assembler`: the stream state machine every adapter's events pass
//! through. It enforces the order and the bound on a call's arguments,
//! redacts text and
//! reasoning as they arrive, decides each tool call's disposition, and ends
//! in exactly one outcome: a final completion, a failure with the content
//! accepted before it, or a failure alone. It never retries; that is the
//! engine's.

mod calls;

use super::stream::{Completion, StopReason, StreamEvent};
use super::usage::UsageSeen;
use super::{ContentBlock, InvalidReason, ProviderError};
use crate::redact::{Redactor, StreamRedactor};
use calls::Calls;
pub use calls::MAX_ARGS_BYTES;

/// Redacted text the engine may show as it streams.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    Text(String),
    Reasoning(String),
}

/// How assembly ended.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Debug)]
pub enum Outcome {
    /// The stream reached `Done`: the completion and its usage are final,
    /// whatever arrives after it.
    Done { completion: Completion },
    /// The stream failed. `partial` holds what was accepted before it,
    /// rejected calls in their safe shape, and is absent when nothing was.
    Failed {
        partial: Option<Completion>,
        error: ProviderError,
    },
}

/// Where the stream stands.
enum Phase {
    Idle,
    Streaming,
    /// After `Stop`, awaiting the final usage.
    Stopped,
    /// After the final usage, awaiting `Done`.
    Finalizing,
    Done,
    Failed(ProviderError),
}

/// Text or reasoning still arriving, with what of it was released.
struct Run<'r> {
    reasoning: bool,
    redactor: StreamRedactor<&'r Redactor>,
    released: String,
}

/// One block of the completion, in stream order.
enum Part {
    Block(ContentBlock),
    /// A tool call, by its position among the calls.
    Call(usize),
}

/// Assembles one attempt's stream.
pub struct Assembler<'r> {
    redactor: &'r Redactor,
    phase: Phase,
    parts: Vec<Part>,
    run: Option<Run<'r>>,
    calls: Calls,
    usage: UsageSeen,
    stop: Option<StopReason>,
    response_id: Option<String>,
}

impl<'r> Assembler<'r> {
    /// An assembler for one stream, redacting with `redactor`.
    #[must_use]
    pub fn new(redactor: &'r Redactor) -> Self {
        Self {
            redactor,
            phase: Phase::Idle,
            parts: Vec::new(),
            run: None,
            calls: Calls::default(),
            usage: UsageSeen::default(),
            stop: None,
            response_id: None,
        }
    }

    /// Whether the stream reached its one outcome, so that nothing it yields
    /// later can change the completion, the error or the usage
    /// [`Assembler::finish`] returns; it can only be reported as arriving
    /// after `Done`.
    #[must_use]
    pub const fn is_settled(&self) -> bool {
        matches!(self.phase, Phase::Done | Phase::Failed(_))
    }

    /// Takes what the adapter yielded and returns the text now safe to show.
    pub fn push(&mut self, item: Result<StreamEvent, ProviderError>) -> Vec<Shown> {
        match (item, &self.phase) {
            (_, Phase::Failed(_) | Phase::Done) => Vec::new(),
            // The usage is what this stream accepted, whatever the adapter
            // says it saw.
            (Err(error), _) => self.fail(error.with_usage(self.usage)),
            (Ok(event), _) => self.event(event),
        }
    }

    /// The cancellation token fired.
    pub fn cancel(&mut self) -> Vec<Shown> {
        match self.phase {
            Phase::Failed(_) | Phase::Done => Vec::new(),
            _ => self.fail(ProviderError::Cancelled { usage: self.usage }),
        }
    }

    /// The stream ended; anything short of `Done` fails.
    pub fn end(&mut self) -> Vec<Shown> {
        match self.phase {
            Phase::Failed(_) | Phase::Done => Vec::new(),
            _ => self.invalid(InvalidReason::EofBeforeDone),
        }
    }

    /// The one outcome of the stream. A stream not yet ended is ended first.
    #[must_use]
    pub fn finish(mut self) -> Outcome {
        drop(self.end());
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Done => Outcome::Done {
                completion: self.into_completion(false),
            },
            Phase::Failed(error) => {
                let partial = (!self.parts.is_empty()).then(|| self.into_completion(true));
                Outcome::Failed { partial, error }
            }
            // `end` leaves only those two.
            Phase::Idle | Phase::Streaming | Phase::Stopped | Phase::Finalizing => {
                Outcome::Failed {
                    partial: None,
                    error: ProviderError::InvalidDelivery {
                        reason: InvalidReason::EofBeforeDone,
                        usage: self.usage,
                    },
                }
            }
        }
    }

    fn event(&mut self, event: StreamEvent) -> Vec<Shown> {
        match (&self.phase, event) {
            (Phase::Idle, StreamEvent::Started { response_id }) => {
                self.response_id = response_id;
                self.phase = Phase::Streaming;
                Vec::new()
            }
            (Phase::Streaming, event) => self.streaming(event),
            (
                Phase::Stopped,
                StreamEvent::Usage {
                    usage,
                    is_final: true,
                },
            ) => {
                self.usage = UsageSeen(Some(usage));
                self.phase = Phase::Finalizing;
                Vec::new()
            }
            (Phase::Finalizing, StreamEvent::Done) => {
                self.phase = Phase::Done;
                Vec::new()
            }
            _ => self.invalid(InvalidReason::Protocol),
        }
    }

    fn streaming(&mut self, event: StreamEvent) -> Vec<Shown> {
        match event {
            StreamEvent::TextDelta(text) => self.text(&text, false),
            StreamEvent::ReasoningDelta(text) => self.text(&text, true),
            StreamEvent::ToolCallStart { index, id, name } => {
                let shown = self.close_run();
                let position = self.calls.start(index, id, name);
                self.parts.push(Part::Call(position));
                shown
            }
            StreamEvent::ToolCallArgsDelta { index, text } => {
                match self.calls.append(index, &text) {
                    Ok(()) => Vec::new(),
                    Err(reason) => self.invalid(reason),
                }
            }
            StreamEvent::ToolCallEnd { index } => match self.calls.end(index) {
                Ok(()) => Vec::new(),
                Err(reason) => self.invalid(reason),
            },
            StreamEvent::Opaque(block) => self.opaque(block),
            StreamEvent::Usage {
                usage,
                is_final: false,
            } => {
                self.usage = UsageSeen(Some(usage));
                Vec::new()
            }
            StreamEvent::Stop(reason) => {
                if self.calls.any_open() {
                    return self.invalid(InvalidReason::Protocol);
                }
                let shown = self.close_run();
                self.stop = Some(redacted(reason, self.redactor));
                self.phase = Phase::Stopped;
                shown
            }
            StreamEvent::Started { .. }
            | StreamEvent::Usage { is_final: true, .. }
            | StreamEvent::Done => self.invalid(InvalidReason::Protocol),
        }
    }

    /// Appends text or reasoning and returns what the redactor released.
    fn text(&mut self, text: &str, reasoning: bool) -> Vec<Shown> {
        let starts_block = self
            .run
            .as_ref()
            .is_none_or(|run| run.reasoning != reasoning);
        let mut shown = Vec::new();
        if starts_block {
            shown = self.close_run();
        }
        let redactor = self.redactor;
        let run = self.run.get_or_insert_with(|| Run {
            reasoning,
            redactor: redactor.stream(),
            released: String::new(),
        });
        let released = run.redactor.push(text);
        if !released.is_empty() {
            run.released.push_str(&released);
            shown.push(shown_as(reasoning, released));
        }
        shown
    }

    /// Ends the text or reasoning still arriving, releasing what the
    /// redactor held, and keeps it as a block.
    fn close_run(&mut self) -> Vec<Shown> {
        let Some(mut run) = self.run.take() else {
            return Vec::new();
        };
        let tail = run.redactor.finish();
        run.released.push_str(&tail);
        let text = run.released;
        self.parts.push(Part::Block(if run.reasoning {
            ContentBlock::ReasoningSummary { text }
        } else {
            ContentBlock::Text { text }
        }));
        if tail.is_empty() {
            Vec::new()
        } else {
            vec![shown_as(run.reasoning, tail)]
        }
    }

    /// Keeps an opaque block.
    fn opaque(&mut self, block: ContentBlock) -> Vec<Shown> {
        if !matches!(block, ContentBlock::Opaque { .. }) {
            return self.invalid(InvalidReason::Protocol);
        }
        let shown = self.close_run();
        self.parts.push(Part::Block(block));
        shown
    }

    fn invalid(&mut self, reason: InvalidReason) -> Vec<Shown> {
        self.fail(ProviderError::InvalidDelivery {
            reason,
            usage: self.usage,
        })
    }

    /// Fails the stream, keeping what was accepted: the text held so far is
    /// released and every open call is rejected as incomplete.
    fn fail(&mut self, error: ProviderError) -> Vec<Shown> {
        let shown = self.close_run();
        self.calls.close_incomplete();
        self.phase = Phase::Failed(error);
        shown
    }

    fn into_completion(self, partial: bool) -> Completion {
        let mut calls: Vec<Option<ContentBlock>> = self
            .calls
            .into_blocks(self.redactor)
            .into_iter()
            .map(Some)
            .collect();
        let content = self
            .parts
            .into_iter()
            .filter_map(|part| match part {
                Part::Block(block) => Some(block),
                Part::Call(position) => calls.get_mut(position).and_then(Option::take),
            })
            .collect();
        Completion {
            content,
            stop: self.stop,
            usage_seen: self.usage,
            response_id: self.response_id,
            partial,
        }
    }
}

const fn shown_as(reasoning: bool, text: String) -> Shown {
    if reasoning {
        Shown::Reasoning(text)
    } else {
        Shown::Text(text)
    }
}

/// `reason`, a named one redacted.
fn redacted(reason: StopReason, redactor: &Redactor) -> StopReason {
    match reason {
        StopReason::Other(named) => StopReason::Other(redactor.redact(&named).into_owned()),
        known => known,
    }
}

#[cfg(test)]
mod tests;
