//! One model step: the request a turn sends, the stream of each attempt
//! through the assembler, and the records of what came back and what it
//! cost. A failed attempt that accepted nothing is retried as the
//! provider contract's policy allows, up to three attempts under one op; one
//! the endpoint refused or kept limiting, or that could not reach it, may go
//! once more on the fallback model; any other failure ends the turn.

use std::pin::pin;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::admit::Ran;
use super::calls::{ToolUse, tool_uses};
use super::inbox::Woke;
use super::{Session, SessionError, Totals, error_message};
use crate::frontend::{ContextUse, EventKind, Retry};
use crate::provider::{
    Assembler, Capabilities, Completion, ContentBlock, Limits, Message, ModelRequest, Outcome,
    ProviderError, Reasoning, Shown, StopReason as WireStop, Tags, ToolChoice,
};
use crate::record::{
    ErrorClass, ErrorInfo, ModelOutput, Money, Op, RecordBody, Refusal, RequestOutcome,
    RequestStarted, RequestStatus, StopReason, TurnEnd, Usage,
};
use crate::redact::Redactor;

/// Where a turn goes after a step.
pub(super) enum Next {
    /// The model's calls were answered, and it is asked again.
    Continue,
    End(TurnEnd),
}

/// What the user is told of a reply with neither text nor a call, by why
/// the endpoint said it stopped.
const fn empty_reply(stop: Option<&WireStop>) -> &'static str {
    match stop {
        Some(WireStop::Refusal) => "The model declined to answer: the endpoint reported a refusal.",
        Some(WireStop::ContentFilter) => "The endpoint's content filter stopped the reply.",
        // A reply the output limit cut has its own error and never gets here.
        Some(WireStop::End | WireStop::ToolUse | WireStop::MaxTokens | WireStop::Other(_))
        | None => "The model returned an empty reply.",
    }
}

impl Session {
    /// Combines the model result and its calls before any retry.
    pub(super) const fn after_calls(next: Next, ran: Ran, cancelled: bool) -> Next {
        match (ran, next) {
            (_, Next::Continue) if cancelled => Next::End(TurnEnd::Cancelled),
            (Ran::Stopped, Next::Continue) => Next::End(TurnEnd::Error),
            (_, next) => next,
        }
    }
}

/// How an attempt ended, as its `request_outcome` records it.
pub(super) struct Ended {
    pub(super) status: RequestStatus,
    pub(super) error: Option<ErrorInfo>,
    pub(super) usage: Usage,
    pub(super) stop: Option<WireStop>,
    /// What was accepted, complete or partial.
    pub(super) completion: Option<Completion>,
    /// Set when the turn ends whatever the model asked for.
    end: Option<TurnEnd>,
    /// The wait before another attempt, when the retry policy allows one.
    pub(super) retry: Option<Retry>,
    /// Set when the last attempt was refused, still limited or never
    /// connected, with nothing accepted: what may move to the fallback.
    pub(super) fallback: Option<Moves>,
}

/// What moves to the fallback model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Moves {
    /// The endpoint was still limiting or failing after the retries, which
    /// usually clears by itself.
    Turn,
    /// The endpoint refused, asked for too long a wait or could not be
    /// reached, so the next turn would fail too.
    Session,
}

impl Ended {
    /// How `outcome` ended, `next` being the attempt a retry would make,
    /// `jitter` the uniform value in −1 to 1 its backoff moves by, and
    /// `limit` the output the request asked for at most.
    pub(super) fn of(
        outcome: Outcome,
        redactor: &Redactor,
        (next, jitter): (u32, f64),
        limit: u32,
    ) -> Self {
        match outcome {
            Outcome::Done { completion } => Self::done(completion, limit),
            Outcome::Failed { partial, error } => {
                Self::failed(partial, &error, redactor, next, jitter)
            }
        }
    }

    /// A completed attempt; one the output limit cut ends the turn as an
    /// error naming the limit, its text kept and its calls not run.
    fn done(completion: Completion, limit: u32) -> Self {
        let cut = completion.stop == Some(WireStop::MaxTokens);
        Self {
            status: RequestStatus::Completed,
            error: cut.then(|| ErrorInfo {
                class: ErrorClass::Final,
                message: format!("The response exceeded the {limit} output token maximum."),
            }),
            usage: completion.usage(),
            stop: completion.stop.clone(),
            end: cut.then_some(TurnEnd::Error),
            retry: None,
            fallback: None,
            completion: Some(completion),
        }
    }

    fn failed(
        partial: Option<Completion>,
        error: &ProviderError,
        redactor: &Redactor,
        next: u32,
        jitter: f64,
    ) -> Self {
        let cancelled = matches!(error, ProviderError::Cancelled { .. });
        // Only an attempt that accepted nothing is worth another, and only
        // within the attempts and the wait the policy allows.
        let retryable = error.retryable(partial.is_some());
        let retry = retryable
            .then(|| error.retry_delay(next, jitter))
            .flatten()
            .map(|delay| Retry {
                delay,
                attempt: next,
                cause: error.clone(),
            });
        let class = match error {
            ProviderError::Unsupported { .. } => ErrorClass::Unsupported,
            ProviderError::Status {
                code: 401..=404, ..
            } => ErrorClass::Refused,
            ProviderError::Status { .. } if retryable && retry.is_none() => ErrorClass::Limited,
            _ if retryable => ErrorClass::Retryable,
            _ => ErrorClass::Final,
        };
        let fallback = match (class, error) {
            _ if partial.is_some() || retry.is_some() => None,
            (ErrorClass::Limited, _) if !error.asks_too_long() => Some(Moves::Turn),
            (ErrorClass::Refused | ErrorClass::Limited, _)
            | (_, ProviderError::Unreachable { .. }) => Some(Moves::Session),
            _ => None,
        };
        Self {
            status: if cancelled {
                RequestStatus::Cancelled
            } else {
                RequestStatus::Error
            },
            error: (!cancelled).then(|| {
                let message = error_message(redactor, &error.to_string());
                ErrorInfo { class, message }
            }),
            usage: error.usage().usage(),
            stop: partial
                .as_ref()
                .and_then(|completion| completion.stop.clone()),
            completion: partial,
            end: Some(if cancelled {
                TurnEnd::Cancelled
            } else {
                TurnEnd::Error
            }),
            retry,
            fallback,
        }
    }
}

impl Session {
    /// Tells the front-end how full the window of the model `caps`
    /// describes is, with `tokens` in it; nothing before the first request.
    pub(super) fn emit_context(&self, tokens: u64, caps: &Capabilities) {
        if tokens > 0 {
            self.emit(EventKind::Context(ContextUse {
                tokens,
                window: caps.max_context,
            }));
        }
    }

    /// What the session model can take, by its adapter.
    pub(super) fn capabilities(&self) -> Capabilities {
        self.active.provider.capabilities(&self.active.model.model)
    }

    /// The most output a request to the model `caps` describes asks for:
    /// the session's limit, within what the model produces and a quarter of
    /// its window, so that its input keeps room.
    pub(super) fn reply_limit(&self, caps: &Capabilities) -> u32 {
        self.limits
            .max_output_tokens
            .min(caps.max_output)
            .min(caps.max_context / 4)
    }

    /// The request for the first attempt of `op`, carrying `messages`,
    /// each tool result within a quarter of the model's window, each image
    /// replaced by a note for a model that takes none, and only the
    /// provider state the active endpoint gave.
    pub(super) fn request(
        &self,
        mut messages: Vec<Message>,
        caps: &Capabilities,
        op: Op,
    ) -> ModelRequest {
        let endpoint = self.active.model.endpoint.as_str();
        for message in &mut messages {
            message.content.retain(|block| {
                !matches!(block, ContentBlock::Opaque { endpoint: from, .. } if from.as_deref() != Some(endpoint))
            });
        }
        super::bound::bound_results(&mut messages, caps.max_context);
        if !caps.images {
            super::bound::leave_out_images(&mut messages);
        }
        ModelRequest {
            model: self.active.model.clone(),
            system: self.prefix.clone(),
            messages,
            tools: self
                .offering
                .as_ref()
                .map_or_else(Vec::new, |offering| offering.specs().to_vec()),
            tool_choice: if self.offering.is_some() {
                ToolChoice::Auto
            } else {
                ToolChoice::None
            },
            effort: self
                .active
                .effort
                .filter(|_| caps.reasoning != Reasoning::None),
            limits: Limits {
                max_output_tokens: self.reply_limit(caps),
                ..self.limits
            },
            tags: Tags {
                session: self.writer.session(),
                op,
                attempt: 1,
            },
        }
    }

    /// Sends the turn's next request, retrying it as
    /// [`ProviderError::retryable`] allows, and
    /// records what came of each attempt; one the endpoint refused or kept
    /// limiting, or that could not reach it, with nothing accepted, is sent
    /// again by the next step, on the fallback model when the turn can move
    /// to it.
    pub(super) async fn step(
        &mut self,
        cancel: &CancellationToken,
        totals: &mut Totals,
    ) -> Result<Next, SessionError> {
        // A cancel already sent ends the turn before anything is sent.
        self.drain_inbox(Some(cancel))?;
        self.report_ended()?;
        self.take_lasting()?;
        if cancel.is_cancelled() {
            return Ok(Next::End(TurnEnd::Cancelled));
        }
        self.deliver_queued(cancel).await?;
        if self.compact_if_full(cancel).await?.is_some() {
            return Ok(Next::End(TurnEnd::Error));
        }
        if cancel.is_cancelled() {
            return Ok(Next::End(TurnEnd::Cancelled));
        }
        let caps = self.capabilities();
        let op = self.writer.next_seq();
        let mut request = self.request(self.fold()?.messages, &caps, op);
        // The policy's delay is `None` past the last attempt, which bounds
        // this loop.
        let mut attempt = 1;
        loop {
            request.tags.attempt = attempt;
            let Some(outcome) = self.stream(request.clone(), true, cancel).await? else {
                return Ok(Next::End(TurnEnd::Error));
            };
            if attempt == 1 {
                totals.steps += 1;
            }
            let mut ended = Ended::of(
                outcome,
                &self.redactor,
                (attempt + 1, self.pause.jitter()),
                request.limits.max_output_tokens,
            );
            let (retry, fallback) = (ended.retry.take(), ended.fallback);
            let (next, calls) = self.record_outcome(op, attempt, ended, totals)?;
            if let Some(moves) = fallback
                && !cancel.is_cancelled()
                && self.fall_back(moves)?
            {
                return Ok(Next::Continue);
            }
            let ran = match calls {
                Some(uses) => {
                    let stopping = !matches!(next, Next::Continue);
                    self.answer(uses, stopping, cancel).await?
                }
                None => Ran::Finished,
            };
            let next = Self::after_calls(next, ran, cancel.is_cancelled());
            let Some(retry) = retry else {
                return Ok(next);
            };
            if !self.wait(retry, cancel).await? {
                return Ok(Next::End(TurnEnd::Cancelled));
            }
            attempt += 1;
        }
    }

    /// Waits before `retry`, acting on commands meanwhile; says
    /// whether the wait ran its course rather than being cancelled.
    pub(super) async fn wait(
        &mut self,
        retry: Retry,
        cancel: &CancellationToken,
    ) -> Result<bool, SessionError> {
        let pause = Arc::clone(&self.pause);
        let mut slept = pause.sleep(retry.delay);
        self.emit(EventKind::Retrying(retry));
        let mut cancelled = pin!(cancel.cancelled());
        loop {
            match self
                .woken(cancelled.as_mut(), |cx| slept.as_mut().poll(cx))
                .await
            {
                Woke::Cancelled => return Ok(false),
                Woke::Other(()) => return Ok(true),
                Woke::Inbound(inbound) => self.handle(inbound, Some(cancel))?,
            }
        }
    }

    /// Records that `request` starts and streams it through the assembler,
    /// showing redacted text as it arrives and acting on commands, until the
    /// stream settles, ends or `cancel` fires; `None`, with nothing sent or
    /// recorded, once the run's spending limit is reached. A command whose
    /// record cannot be written stops the session with the request open,
    /// for resume to close.
    pub(super) async fn stream(
        &mut self,
        request: ModelRequest,
        shown: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<Outcome>, SessionError> {
        let Tags { op, attempt, .. } = request.tags;
        // A request that passes may still go out after an agent's reply
        // spends the last of the limit: one of the replies it may go over by.
        if self.limit_reached() {
            return Ok(None);
        }
        self.append(RecordBody::RequestStarted(RequestStarted {
            op,
            attempt,
            endpoint: self.active.model.endpoint.to_string(),
            model: self.active.model.model.to_string(),
        }))?;
        let redactor = Arc::clone(&self.redactor);
        let provider = Arc::clone(&self.active.provider);
        let mut assembler = Assembler::new(&redactor);
        let mut stream = provider.stream(request, cancel.clone());
        let mut cancelled = pin!(cancel.cancelled());
        loop {
            let woke = self
                .woken(cancelled.as_mut(), |cx| stream.as_mut().poll_next(cx))
                .await;
            let (shown_now, ended) = match woke {
                Woke::Other(Some(item)) => (assembler.push(item), false),
                Woke::Other(None) => (assembler.end(), true),
                Woke::Cancelled => (assembler.cancel(), true),
                Woke::Inbound(inbound) => {
                    self.handle(inbound, Some(cancel))?;
                    continue;
                }
            };
            for delta in shown_now.into_iter().filter(|_| shown) {
                self.emit(match delta {
                    Shown::Text(text) => EventKind::TextDelta { op, attempt, text },
                    Shown::Reasoning(text) => EventKind::ReasoningDelta { op, attempt, text },
                });
            }
            // An adapter may keep a settled stream open; nothing it yields
            // could change the outcome, so the turn does not wait for it.
            if ended || assembler.is_settled() {
                return Ok(Some(assembler.finish()));
            }
        }
    }

    /// Writes the attempt's output and outcome, and says where the turn goes
    /// and which calls it answers.
    fn record_outcome(
        &mut self,
        op: Op,
        attempt: u32,
        ended: Ended,
        totals: &mut Totals,
    ) -> Result<(Next, Option<Vec<ToolUse>>), SessionError> {
        let cost = self.cost(&ended.usage)?;
        self.count_spend(cost);
        let empty = ended
            .completion
            .as_ref()
            .is_some_and(|completion| completion.content.is_empty());
        let uses = match ended.completion {
            Some(completion) if !completion.content.is_empty() => {
                let stopping = ended.end.is_some();
                let uses = tool_uses(
                    &completion.content,
                    self.offering.as_ref(),
                    &self.tools,
                    stopping,
                );
                self.write_output(op, attempt, completion)?;
                uses
            }
            _ => Vec::new(),
        };
        self.append_outcome(RequestOutcome {
            op,
            attempt,
            status: ended.status,
            error: ended.error,
            usage: ended.usage,
            cost_usd: cost,
            stop_reason: ended.stop.as_ref().map(StopReason::from),
        })?;
        totals.add(ended.usage, cost)?;
        let folded = self.fold()?;
        self.emit(EventKind::Meter(folded.spent));
        let caps = self.capabilities();
        self.emit_context(folded.context, &caps);
        let called = !uses.is_empty();
        let next = match ended.end {
            Some(end) => Next::End(end),
            None if called => Next::Continue,
            // Kept out of the history, which no provider takes an empty
            // message in; the user is told instead of seeing nothing.
            None if empty => {
                self.refuse(Refusal::Reply, empty_reply(ended.stop.as_ref()))?;
                Next::End(TurnEnd::Error)
            }
            None => Next::End(TurnEnd::Completed),
        };
        Ok((next, called.then_some(uses)))
    }

    /// What `usage` costs at the session model's prices; `None` when the
    /// model has none.
    pub(super) fn cost(&self, usage: &Usage) -> Result<Option<Money>, SessionError> {
        self.active
            .prices
            .as_ref()
            .map(|prices| prices.cost(usage).ok_or(SessionError::Money))
            .transpose()
    }

    fn write_output(
        &mut self,
        op: Op,
        attempt: u32,
        completion: Completion,
    ) -> Result<(), SessionError> {
        self.append(RecordBody::ModelOutput(ModelOutput {
            op,
            attempt,
            truncated_output: completion.stop == Some(WireStop::MaxTokens),
            partial: completion.partial,
            content: completion.content,
        }))?;
        Ok(())
    }
}
