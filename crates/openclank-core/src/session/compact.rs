//! Compaction: the model summarizes every turn but the last ones, and the
//! summary takes their place in the conversation, freeing room in the
//! context window. The summary request is recorded like any request, its
//! text in the `compacted` record rather than as the model's output.

use tokio_util::sync::CancellationToken;

use super::Session;
use super::SessionError;
use super::commands::Refusal;
use super::step::Ended;
use crate::frontend::EventKind;
use crate::provider::{Capabilities, ContentBlock, Message, MessageRole, ToolChoice};
use crate::record::{
    Compacted, ErrorClass, Op, RecordBody, RequestOutcome, RequestStarted, RequestStatus,
};

/// The turns a compaction keeps as they were, the last one included.
const KEPT_TURNS: u32 = 2;

/// Why a turn stops when compacting cannot free room.
pub(super) const STILL_FULL: &str = "The context is still full after two compactions; start a new session, or ask for less at once.";

/// The compactions that may follow one another, each refused or leaving the
/// window as full, before the turn stops.
const MAX_COMPACTIONS_IN_A_ROW: u32 = 2;

/// What the model is asked for, after the turns it summarizes.
const SUMMARY_PROMPT: &str = "Summarize the conversation so far, so that you can continue the work from the summary alone. Keep the user's goals and instructions, the decisions made and why, the files read or changed and how, the commands run and what they showed, and what remains to be done. Be specific and brief. Reply with the summary only.";

impl Session {
    /// Compacts the conversation when `/compact` asked for it.
    pub(super) async fn compact_if_asked(
        &mut self,
        quit: &CancellationToken,
    ) -> Result<(), SessionError> {
        if !std::mem::take(&mut self.compact_asked) || self.quitting {
            return Ok(());
        }
        // Between turns, on the model the next turn would run on: a planner
        // only while planning.
        self.take_next_model();
        self.compact(&quit.child_token()).await.map(drop)
    }

    /// Summarizes every turn before the last [`KEPT_TURNS`] and records the
    /// summary in their place; says why when there is nothing to summarize
    /// or the request fails. Returns whether it compacted.
    pub(super) async fn compact(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<bool, SessionError> {
        let folded = self.fold()?;
        let kept_from = folded.turn.saturating_sub(KEPT_TURNS - 1);
        let Some(earlier) = folded.before_turn(kept_from).filter(|_| kept_from > 1) else {
            self.refuse(
                Refusal::Compact,
                "Nothing to compact yet: the last turns are kept as they are.",
            )?;
            return Ok(false);
        };
        let mut messages = earlier.to_vec();
        messages.push(Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: SUMMARY_PROMPT.to_owned(),
            }],
        });
        let (op, asked) = self.ask_aside(messages, cancel).await?;
        let summary = match asked {
            Aside::Text(summary) => summary,
            Aside::Failed { why, .. } => {
                self.refuse(Refusal::Compact, &format!("Nothing was compacted: {why}."))?;
                return Ok(false);
            }
        };
        self.append(RecordBody::Compacted(Compacted {
            op,
            kept_from,
            summary,
        }))?;
        Ok(true)
    }

    /// Asks the model `messages` beside a turn, calling no tool, with the
    /// attempts and retries a turn's request makes, each recorded under one
    /// new operation, and the meter updated. Returns that operation and the
    /// reply's text, or why there is none.
    pub(super) async fn ask_aside(
        &mut self,
        messages: Vec<Message>,
        cancel: &CancellationToken,
    ) -> Result<(Op, Aside), SessionError> {
        let caps = self.capabilities();
        let op = self.writer.next_seq();
        let mut request = self.request(messages, &caps, op);
        // The tools stay, since a protocol may refuse earlier calls without
        // them and the cached prefix holds them; none may be called.
        request.tool_choice = ToolChoice::None;
        let mut attempt = 1;
        let mut waited_out = true;
        let ended = loop {
            self.append(RecordBody::RequestStarted(RequestStarted {
                op,
                attempt,
                endpoint: self.active.model.endpoint.to_string(),
                model: self.active.model.model.to_string(),
            }))?;
            request.tags.attempt = attempt;
            let outcome = self.stream(request.clone(), false, cancel).await?;
            let ended = Ended::of(
                outcome,
                &self.redactor,
                (attempt + 1, self.pause.jitter()),
                request.limits.max_output_tokens,
            );
            let cost = self.cost(&ended.usage)?;
            self.append(RecordBody::RequestOutcome(RequestOutcome {
                op,
                attempt,
                status: ended.status,
                error: ended.error.clone(),
                usage: ended.usage,
                cost_usd: cost,
                stop_reason: ended.stop.as_ref().map(Into::into),
            }))?;
            let Some(delay) = ended.retry else {
                break ended;
            };
            if !self.wait(delay, cancel).await? {
                waited_out = false;
                break ended;
            }
            attempt += 1;
        };
        let spent = self.fold()?.spent;
        self.emit(EventKind::Meter(spent));
        let text = ended
            .completion
            .filter(|_| ended.status == RequestStatus::Completed && ended.error.is_none())
            .map(|completion| text_of(&completion.content))
            .filter(|text| !text.trim().is_empty());
        let asked = match (text, ended.status, ended.error) {
            (Some(text), ..) => Aside::Text(text),
            (None, RequestStatus::Cancelled, _) => Aside::cancelled(),
            // A cancel during the wait for another attempt.
            _ if !waited_out => Aside::cancelled(),
            (None, _, Some(error)) => Aside::Failed {
                mendable: error.class == ErrorClass::Refused,
                why: error.message,
            },
            (None, _, None) => Aside::Failed {
                why: "it wrote nothing".to_owned(),
                mendable: false,
            },
        };
        Ok((op, asked))
    }

    /// What the next request needs of a window like `caps`'s: the context
    /// the last completed request held, what the conversation gained since,
    /// and the reply it asks for; `None` when nothing is known since the
    /// last compaction.
    pub(super) fn context_needed(&self, caps: &Capabilities) -> Result<Option<u64>, SessionError> {
        let folded = self.fold()?;
        if folded.context == 0 {
            return Ok(None);
        }
        Ok(Some(
            folded
                .context
                .saturating_add(super::bound::tokens(folded.gained(), caps.max_context))
                .saturating_add(u64::from(self.reply_limit(caps))),
        ))
    }

    /// Compacts before a request that wouldn't fit the window: the context
    /// the last completed request held, what the conversation gained since,
    /// and the reply the request asks for. Returns `false` when the turn
    /// must stop: two compactions in a row compacted nothing or freed too
    /// little.
    pub(super) async fn compact_if_full(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<bool, SessionError> {
        let caps = self.capabilities();
        // Nothing known since the last compaction: the next request says
        // whether it freed enough.
        if self
            .context_needed(&caps)?
            .is_none_or(|needed| needed <= u64::from(caps.max_context))
        {
            self.compactions_in_a_row = 0;
            return Ok(true);
        }
        if self.compactions_in_a_row >= MAX_COMPACTIONS_IN_A_ROW {
            self.refuse(Refusal::Compact, STILL_FULL)?;
            return Ok(false);
        }
        self.compactions_in_a_row += 1;
        let compacted = self.compact(cancel).await?;
        // The second refusal in a row stops the turn at once; a cancel ends
        // it as a cancel instead.
        if !compacted
            && !cancel.is_cancelled()
            && self.compactions_in_a_row >= MAX_COMPACTIONS_IN_A_ROW
        {
            self.refuse(Refusal::Compact, STILL_FULL)?;
            return Ok(false);
        }
        Ok(true)
    }
}

/// The text blocks of `content`, joined.
pub(super) fn text_of(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// What a request beside a turn came back with.
pub(super) enum Aside {
    /// The reply's text, not empty.
    Text(String),
    /// No text, and why, as the user is told.
    Failed {
        why: String,
        /// Whether only you can fix it: a refused key, or a model that
        /// isn't there.
        mendable: bool,
    },
}

impl Aside {
    fn cancelled() -> Self {
        Self::Failed {
            why: "it was cancelled".to_owned(),
            mendable: false,
        }
    }
}
