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
use crate::provider::{ContentBlock, Message, MessageRole, ToolChoice};
use crate::record::{Compacted, RecordBody, RequestOutcome, RequestStarted, RequestStatus};

/// The turns a compaction keeps as they were, the last one included.
const KEPT_TURNS: u32 = 2;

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
        self.compact(&quit.child_token()).await
    }

    /// Summarizes every turn before the last [`KEPT_TURNS`] and records the
    /// summary in their place; says why when there is nothing to summarize
    /// or the request fails.
    pub(super) async fn compact(&mut self, cancel: &CancellationToken) -> Result<(), SessionError> {
        let folded = self.fold()?;
        let kept_from = folded.turn.saturating_sub(KEPT_TURNS - 1);
        let Some(earlier) = folded.before_turn(kept_from).filter(|_| kept_from > 1) else {
            return self.refuse(
                Refusal::Compact,
                "Nothing to compact yet: the last turns are kept as they are.",
            );
        };
        let mut messages = earlier.to_vec();
        messages.push(Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: SUMMARY_PROMPT.to_owned(),
            }],
        });
        let caps = self.capabilities();
        let op = self.writer.next_seq();
        let mut request = self.request(messages, &caps, op);
        request.tools = Vec::new();
        request.tool_choice = ToolChoice::None;
        // Attempts as a turn's request makes them, under the same retry
        // policy; each is recorded under the one operation.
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
            let ended = Ended::of(outcome, &self.redactor, attempt + 1, self.pause.jitter());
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
        let summary = ended
            .completion
            .filter(|_| ended.status == RequestStatus::Completed)
            .map(|completion| text_of(&completion.content))
            .filter(|summary| !summary.trim().is_empty());
        let Some(summary) = summary else {
            let why = match (ended.status, ended.error) {
                (RequestStatus::Cancelled, _) => "it was cancelled".to_owned(),
                // A cancel during the wait for another attempt.
                _ if !waited_out => "it was cancelled".to_owned(),
                (_, Some(error)) => error.message,
                (_, None) => "it wrote no summary".to_owned(),
            };
            return self.refuse(Refusal::Compact, &format!("Nothing was compacted: {why}."));
        };
        self.append(RecordBody::Compacted(Compacted {
            op,
            kept_from,
            summary,
        }))?;
        Ok(())
    }
}

/// The text blocks of `content`, joined.
fn text_of(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}
