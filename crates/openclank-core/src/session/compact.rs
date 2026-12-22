//! Compaction: the model summarizes the older part of the conversation,
//! and the summary takes its place, freeing room in the context window.
//! `/compact` keeps the last turns as they were. Automatic compaction does
//! too while they take at most half the window, and otherwise keeps the
//! messages that started the latest turn and the model's last reply with
//! what followed it, or only the turn's message when it has no reply yet.
//! The summary request is recorded like any request, its tool results cut
//! further when it wouldn't fit, and its text in the compaction's record
//! rather than as the model's output.

use tokio_util::sync::CancellationToken;

use super::Session;
use super::SessionError;
use super::bound;
use super::step::Ended;
use crate::frontend::EventKind;
use crate::provider::{Capabilities, ContentBlock, Message, MessageRole, ToolChoice};
use crate::record::{
    Compacted, CompactedInTurn, Conversation, Cut, CutAt, ErrorClass, Op, RecordBody, Refusal,
    RequestOutcome, RequestStatus,
};

/// The turns a compaction keeps as they were, the last one included.
const KEPT_TURNS: u32 = 2;

/// What `/compact` says when it has nothing to summarize.
const NOTHING_TO_COMPACT: &str = "Nothing to compact yet: the last turns are kept as they are.";

/// Why a turn stops when two compactions in a row couldn't free room.
pub(super) const STILL_FULL: &str = "The context is still full after two compactions: the latest results are too large for this model's window. Ask for less at once, or switch to a model with a larger window.";

/// Why a turn stops when what a cut would keep can't fit by itself.
pub(super) const TOO_LARGE_ALONE: &str = "Nothing was compacted: the latest step alone is too large for this model's window. Send your next message to compact the conversation before it, or switch to a model with a larger window.";

/// The compactions that may follow one another, each refused or leaving the
/// window as full, before the turn stops.
const MAX_COMPACTIONS_IN_A_ROW: u32 = 2;

/// What the model is asked for, after the turns it summarizes.
pub(super) const SUMMARY_PROMPT: &str = "Summarize the conversation so far, so that you can continue the work from the summary alone. Keep the user's goals and instructions, the decisions made and why, the files read or changed and how, the commands run and what they showed, and what remains to be done. Be specific and brief. Reply with the summary only.";

/// What compaction keeps from one request or turn to the next.
#[derive(Default)]
pub(super) struct Compaction {
    /// Set by `/compact`, with its focus: the conversation is compacted once
    /// no turn runs.
    asked: Option<String>,
    /// The automatic compactions since a request last left enough room.
    in_a_row: u32,
    /// About how many tokens the system prompt and tools of the last
    /// completed request took; `None` before the first.
    prefix_measured: Option<u64>,
}

impl Compaction {
    pub(super) fn ask(&mut self, focus: String) {
        self.asked = Some(focus);
    }

    /// Whether the automatic compactions in a row reached their limit.
    const fn is_spent(&self) -> bool {
        self.in_a_row >= MAX_COMPACTIONS_IN_A_ROW
    }
}

impl Session {
    /// Compacts the conversation when `/compact` asked for it, unless only
    /// the last compaction's summary comes before the turns it keeps.
    pub(super) async fn compact_if_asked(
        &mut self,
        quit: &CancellationToken,
    ) -> Result<(), SessionError> {
        let Some(focus) = self.compaction.asked.take() else {
            return Ok(());
        };
        if self.quitting {
            return Ok(());
        }
        let folded = self.fold()?;
        if folded.only_summary_before(first_kept_turn(&folded)) {
            return self.refuse(Refusal::Compact, NOTHING_TO_COMPACT);
        }
        // Between turns, on the model the next turn would run on: a planner
        // only while planning.
        self.take_next_model();
        self.compact(&focus, &quit.child_token()).await.map(drop)
    }

    /// Summarizes every turn before the last [`KEPT_TURNS`], keeping what
    /// `focus` names, and records the summary in their place; says why when
    /// there is nothing to summarize or the request fails. Returns whether
    /// it compacted.
    pub(super) async fn compact(
        &mut self,
        focus: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, SessionError> {
        let folded = self.fold()?;
        let Some((kept_from, earlier)) = earlier_turns(&folded) else {
            self.refuse(Refusal::Compact, NOTHING_TO_COMPACT)?;
            return Ok(false);
        };
        let Some((op, summary)) = self.summarize(earlier, focus, cancel).await? else {
            return Ok(false);
        };
        self.append(RecordBody::Compacted(Compacted {
            op,
            kept_from,
            summary,
        }))?;
        Ok(true)
    }

    /// Summarizes everything before `cut` and records the summary in its
    /// place. Returns whether it compacted.
    async fn compact_at(
        &mut self,
        cut: Cut<'_>,
        cancel: &CancellationToken,
    ) -> Result<bool, SessionError> {
        let Some((op, summary)) = self.summarize(cut.before, "", cancel).await? else {
            return Ok(false);
        };
        self.append(match cut.at {
            CutAt::Reply(kept_reply) => RecordBody::CompactedInTurn(CompactedInTurn {
                op,
                kept_reply,
                summary,
            }),
            CutAt::Turn(kept_from) => RecordBody::Compacted(Compacted {
                op,
                kept_from,
                summary,
            }),
        })?;
        Ok(true)
    }

    /// Asks the model for a summary of `messages`, keeping what `focus`
    /// names, their tool results cut further where the request wouldn't fit
    /// otherwise, and says why when there is none. Returns the request's
    /// operation and the summary.
    async fn summarize(
        &mut self,
        messages: &[Message],
        focus: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<(Op, String)>, SessionError> {
        let text = if focus.is_empty() {
            SUMMARY_PROMPT.to_owned()
        } else {
            format!("{SUMMARY_PROMPT}\n\nThe user's instructions on what to keep: {focus}")
        };
        let prompt = Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text { text }],
        };
        let mut messages: Vec<Message> = messages.iter().cloned().chain([prompt]).collect();
        let caps = self.capabilities();
        let room = u64::from(caps.max_context).saturating_sub(self.prefix_and_reply(&caps));
        bound::fit_results(&mut messages, caps.max_context, room);
        match self.ask_aside(messages, cancel).await? {
            (op, Aside::Text(summary)) => Ok(Some((op, summary))),
            (_, Aside::Failed { why, .. }) => {
                self.refuse(Refusal::Compact, &format!("Nothing was compacted: {why}."))?;
                Ok(None)
            }
        }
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
            request.tags.attempt = attempt;
            let Some(outcome) = self.stream(request.clone(), false, cancel).await? else {
                let why = "the spending limit was reached".to_owned();
                return Ok((
                    op,
                    Aside::Failed {
                        why,
                        mendable: false,
                    },
                ));
            };
            let mut ended = Ended::of(
                outcome,
                &self.redactor,
                (attempt + 1, self.pause.jitter()),
                request.limits.max_output_tokens,
            );
            let cost = self.cost(&ended.usage)?;
            self.count_spend(cost);
            self.append_outcome(RequestOutcome {
                op,
                attempt,
                status: ended.status,
                error: ended.error.clone(),
                usage: ended.usage,
                cost_usd: cost,
                stop_reason: ended.stop.as_ref().map(Into::into),
            })?;
            let Some(retry) = ended.retry.take() else {
                break ended;
            };
            if !self.wait(retry, cancel).await? {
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
    /// the last completed request held, what the conversation and the
    /// system prompt and tools gained since, and the reply it asks for;
    /// `None` when nothing is known since the last compaction.
    pub(super) fn context_needed(&self, caps: &Capabilities) -> Result<Option<u64>, SessionError> {
        let folded = self.fold()?;
        if folded.context == 0 {
            return Ok(None);
        }
        // Unmeasured after a resume until a request completes, the whole
        // prefix counts: it may have grown since the context was recorded.
        let prefix_gained = self
            .prefix_tokens()
            .saturating_sub(self.compaction.prefix_measured.unwrap_or(0));
        Ok(Some(
            folded
                .context
                .saturating_add(bound::tokens(folded.gained(), caps.max_context))
                .saturating_add(prefix_gained)
                .saturating_add(u64::from(self.reply_limit(caps))),
        ))
    }

    /// Compacts before a request that wouldn't fit the window: the context
    /// the last completed request held, what the conversation gained since,
    /// and the reply the request asks for. Keeps the last turns while they
    /// take at most half the window, and cuts before the model's last reply
    /// otherwise, or before the message that started the turn when it has
    /// no reply yet. Returns why the turn must stop, as the user is told:
    /// two compactions in a row compacted nothing or freed too little, or a
    /// cut would leave nothing to summarize, or what it keeps wouldn't fit
    /// beside the system prompt, the tools and the reply.
    pub(super) async fn compact_if_full(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<&'static str>, SessionError> {
        let caps = self.capabilities();
        // Nothing known since the last compaction: the next request says
        // whether it freed enough.
        if self
            .context_needed(&caps)?
            .is_none_or(|needed| needed <= u64::from(caps.max_context))
        {
            self.compaction.in_a_row = 0;
            return Ok(None);
        }
        if self.compaction.is_spent() {
            self.refuse(Refusal::Compact, STILL_FULL)?;
            return Ok(Some(STILL_FULL));
        }
        let folded = self.fold()?;
        let half = u64::from(caps.max_context / 2);
        let last_turns = folded.turns_from(first_kept_turn(&folded));
        let cut = if bound::tokens(last_turns, caps.max_context) <= half {
            None
        } else {
            let prefix_and_reply = self.prefix_and_reply(&caps);
            let fits = |cut: &Cut<'_>| {
                bound::tokens(cut.opening, caps.max_context)
                    .saturating_add(bound::tokens(cut.latest, caps.max_context))
                    .saturating_add(prefix_and_reply)
                    <= u64::from(caps.max_context)
            };
            let Some(cut) = folded.cut().filter(fits) else {
                self.refuse(Refusal::Compact, TOO_LARGE_ALONE)?;
                return Ok(Some(TOO_LARGE_ALONE));
            };
            Some(cut)
        };
        self.compaction.in_a_row += 1;
        let compacted = match cut {
            // Only `/compact` says there is nothing to compact; this request
            // goes as it is.
            None if earlier_turns(&folded).is_none() => false,
            None => self.compact("", cancel).await?,
            Some(cut) => self.compact_at(cut, cancel).await?,
        };
        // The second refusal in a row stops the turn at once; a cancel ends
        // it as a cancel instead.
        if !compacted && !cancel.is_cancelled() && self.compaction.is_spent() {
            self.refuse(Refusal::Compact, STILL_FULL)?;
            return Ok(Some(STILL_FULL));
        }
        Ok(None)
    }

    /// About how many tokens a request to the model `caps` describes takes
    /// besides its messages: the system prompt, the running turn's tools,
    /// and the reply it asks for.
    fn prefix_and_reply(&self, caps: &Capabilities) -> u64 {
        self.prefix_tokens()
            .saturating_add(u64::from(self.reply_limit(caps)))
    }

    /// Writes a request attempt's `outcome`; for a completed one, whose
    /// tokens become the context, keeps how many the system prompt and
    /// tools took, which the next estimate counts any growth from.
    pub(super) fn append_outcome(&mut self, outcome: RequestOutcome) -> Result<(), SessionError> {
        if outcome.status == RequestStatus::Completed {
            self.compaction.prefix_measured = Some(self.prefix_tokens());
        }
        self.append(RecordBody::RequestOutcome(outcome))?;
        Ok(())
    }

    /// About how many tokens the system prompt and the running turn's tools
    /// take.
    fn prefix_tokens(&self) -> u64 {
        let tools = self
            .offering
            .as_ref()
            .map_or(&[][..], |offering| offering.specs());
        bound::prefix_tokens(&self.prefix, tools)
    }
}

/// The first of the last [`KEPT_TURNS`] turns `folded` holds.
const fn first_kept_turn(folded: &Conversation) -> u32 {
    folded.turn.saturating_sub(KEPT_TURNS - 1)
}

/// The first of the last [`KEPT_TURNS`] turns `folded` holds and the
/// messages before it; `None` when there are none to summarize.
fn earlier_turns(folded: &Conversation) -> Option<(u32, &[Message])> {
    let kept_from = first_kept_turn(folded);
    let earlier = folded.before_turn(kept_from).filter(|_| kept_from > 1)?;
    Some((kept_from, earlier))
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
