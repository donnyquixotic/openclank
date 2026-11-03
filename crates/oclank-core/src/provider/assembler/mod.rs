//! The `Assembler`: the stream state machine every adapter's events pass
//! through. It enforces the order and the semantic bounds, redacts text and
//! reasoning as they arrive, screens provider-controlled identities, decides
//! each tool call's disposition, and ends in exactly one outcome: a final
//! completion, a failure with the content accepted before it, or a failure
//! alone. It never retries or reserves; that is the engine's.

mod calls;
mod screen;

use super::stream::{Completion, StopReason, StreamEvent};
use super::usage::UsageSeen;
use super::{ContentBlock, InvalidReason, ProviderError};
use crate::redact::{Redactor, StreamRedactor};
use calls::Calls;
pub use calls::{MAX_ARGS_BYTES, MAX_CALLS};
pub(crate) use screen::screened_cut;
pub use screen::{hides_credential, presentation_withheld};

/// The most text and reasoning one completion may hold, in bytes as they
/// arrived.
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;

/// The most one opaque block may hold, serialized.
pub const MAX_OPAQUE_BYTES: usize = 256 * 1024;

/// The most content blocks one completion may hold: text and reasoning runs,
/// opaque blocks and call occurrences, so that its record fits its line.
pub const MAX_BLOCKS: usize = 256;

/// The longest response id or named stop reason kept, in bytes.
const MAX_LABEL_BYTES: usize = 256;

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
    /// The stream reached `Done`: the completion and its usage are final.
    Done {
        completion: Completion,
        /// Set when an opaque block carried a credential and was dropped;
        /// the engine ends the turn with an error naming it.
        opaque_refused: bool,
        /// Set when anything arrived after `Done`; it changed nothing.
        after_done: Option<InvalidReason>,
    },
    /// The stream failed. `partial` holds what was accepted before it,
    /// rejected calls in their safe shape, and is absent when nothing was.
    Failed {
        partial: Option<Completion>,
        error: ProviderError,
        /// As for `Done`: the turn ends whatever else failed.
        opaque_refused: bool,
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
    redactor: StreamRedactor<'r>,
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
    text_bytes: usize,
    calls: Calls,
    usage: UsageSeen,
    stop: Option<StopReason>,
    response_id: Option<String>,
    opaque_refused: bool,
    after_done: Option<InvalidReason>,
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
            text_bytes: 0,
            calls: Calls::default(),
            usage: UsageSeen::default(),
            stop: None,
            response_id: None,
            opaque_refused: false,
            after_done: None,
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
            (_, Phase::Failed(_)) => Vec::new(),
            (_, Phase::Done) => {
                self.after_done = Some(InvalidReason::DataAfterDone);
                Vec::new()
            }
            (Err(error), _) => {
                let error = screen::screened_error(self.redactor, error, self.usage);
                self.fail(error)
            }
            (Ok(event), _) => self.event(event),
        }
    }

    /// The cancellation token fired.
    pub fn cancel(&mut self) -> Vec<Shown> {
        match self.phase {
            Phase::Failed(_) => Vec::new(),
            Phase::Done => {
                self.after_done = Some(InvalidReason::DataAfterDone);
                Vec::new()
            }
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
            Phase::Done => {
                let (opaque_refused, after_done) = (self.opaque_refused, self.after_done);
                Outcome::Done {
                    completion: self.into_completion(false),
                    opaque_refused,
                    after_done,
                }
            }
            Phase::Failed(error) => {
                let opaque_refused = self.opaque_refused;
                let partial = (!self.parts.is_empty()).then(|| self.into_completion(true));
                Outcome::Failed {
                    partial,
                    error,
                    opaque_refused,
                }
            }
            // `end` leaves only those two.
            Phase::Idle | Phase::Streaming | Phase::Stopped | Phase::Finalizing => {
                Outcome::Failed {
                    partial: None,
                    error: ProviderError::InvalidDelivery {
                        reason: InvalidReason::EofBeforeDone,
                        usage: self.usage,
                    },
                    opaque_refused: self.opaque_refused,
                }
            }
        }
    }

    fn event(&mut self, event: StreamEvent) -> Vec<Shown> {
        match (&self.phase, event) {
            (Phase::Idle, StreamEvent::Started { response_id }) => {
                self.response_id = response_id.filter(|id| self.acceptable_label(id));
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
                self.usage.final_usage = Some(usage);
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
            StreamEvent::ToolCallStart { .. } | StreamEvent::Opaque(_) if self.is_full() => {
                self.invalid(InvalidReason::Oversized)
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                let mut shown = self.close_run();
                match self.calls.start(index, id, name, self.redactor) {
                    Ok(position) => self.parts.push(Part::Call(position)),
                    Err(reason) => shown.extend(self.invalid(reason)),
                }
                shown
            }
            StreamEvent::ToolCallArgsDelta { index, text } => {
                match self.calls.append(index, &text) {
                    Ok(()) => Vec::new(),
                    Err(reason) => self.invalid(reason),
                }
            }
            StreamEvent::ToolCallEnd { index } => match self.calls.end(index, self.redactor) {
                Ok(()) => Vec::new(),
                Err(reason) => self.invalid(reason),
            },
            StreamEvent::Opaque(block) => self.opaque(block),
            StreamEvent::Usage {
                usage,
                is_final: false,
            } => {
                self.usage.progress = Some(usage);
                Vec::new()
            }
            StreamEvent::Stop(reason) => {
                if self.calls.any_open() {
                    return self.invalid(InvalidReason::Protocol);
                }
                let shown = self.close_run();
                self.stop = Some(self.screened(reason));
                self.phase = Phase::Stopped;
                shown
            }
            StreamEvent::Started { .. }
            | StreamEvent::Usage { is_final: true, .. }
            | StreamEvent::Done => self.invalid(InvalidReason::Protocol),
        }
    }

    /// Appends text or reasoning, within the completion's bound, and
    /// returns what the redactor released.
    fn text(&mut self, text: &str, reasoning: bool) -> Vec<Shown> {
        let starts_block = self
            .run
            .as_ref()
            .is_none_or(|run| run.reasoning != reasoning);
        if self.text_bytes + text.len() > MAX_TEXT_BYTES || (starts_block && self.is_full()) {
            return self.invalid(InvalidReason::Oversized);
        }
        self.text_bytes += text.len();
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

    /// Whether the completion holds as many blocks as it may, the run still
    /// arriving included.
    fn is_full(&self) -> bool {
        self.parts.len() + usize::from(self.run.is_some()) >= MAX_BLOCKS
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

    /// Keeps an opaque block within its bound, or drops one that carries a
    /// credential: provider state is never altered, so it cannot be
    /// redacted, only refused.
    fn opaque(&mut self, block: ContentBlock) -> Vec<Shown> {
        if !matches!(block, ContentBlock::Opaque { .. }) {
            return self.invalid(InvalidReason::Protocol);
        }
        let Some(serialized) = screen::serialized_within(&block, MAX_OPAQUE_BYTES) else {
            return self.invalid(InvalidReason::Oversized);
        };
        let shown = self.close_run();
        let hidden = match &block {
            ContentBlock::Opaque { payload, .. } => {
                screen::carries_credential(self.redactor, payload)
            }
            _ => false,
        };
        if hidden || hides_credential(self.redactor, &serialized) {
            self.opaque_refused = true;
        } else {
            self.parts.push(Part::Block(block));
        }
        shown
    }

    /// A named stop reason screened in both its forms and cut to its bound,
    /// so no provider string reaches a record unscreened.
    fn screened(&self, reason: StopReason) -> StopReason {
        match reason {
            // A label is checked as delivered and decoded once, and never
            // parsed: D5's bound for it stops there.
            StopReason::Other(named) if hides_credential(self.redactor, &named) => {
                StopReason::Other(screen::WITHHELD.to_owned())
            }
            StopReason::Other(named) => StopReason::Other(screened_cut(
                self.redactor,
                &named,
                bounded(&named, MAX_LABEL_BYTES),
            )),
            known => known,
        }
    }

    fn acceptable_label(&self, label: &str) -> bool {
        label.len() <= MAX_LABEL_BYTES && !hides_credential(self.redactor, label)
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
            usage: self.usage.settled(),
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

/// How many bytes `text` takes between its quotes as JSON on a record's
/// line: a quote, a backslash and the five short escapes take two, any other
/// control character six, and every other byte one.
pub(crate) fn encoded_len(text: &str) -> usize {
    text.chars().map(encoded_char_len).sum()
}

const fn encoded_char_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\u{8}' | '\t' | '\n' | '\u{c}' | '\r' => 2,
        '\0'..='\u{1f}' => 6,
        _ => c.len_utf8(),
    }
}

/// The longest prefix of `text`, ending at a character boundary, whose
/// encoded length is at most `max`.
fn encoded_prefix(text: &str, max: usize) -> &str {
    let mut used = 0;
    for (at, c) in text.char_indices() {
        used += encoded_char_len(c);
        if used > max {
            return &text[..at];
        }
    }
    text
}

/// `text` cut to at most `max` bytes at a character boundary.
pub(crate) fn bounded(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let cut = (0..=max)
        .rev()
        .find(|&at| text.is_char_boundary(at))
        .unwrap_or(0);
    &text[..cut]
}

#[cfg(test)]
mod tests;
