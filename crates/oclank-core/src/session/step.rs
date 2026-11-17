//! One model step: the request a turn sends, the stream of each attempt
//! through the assembler, and the records of what came back and what it
//! cost. A failed attempt that accepted nothing is retried as the
//! provider contract's policy allows, up to three attempts under one op; any
//! other failure ends the turn.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::admit::Ran;
use super::calls::{ToolUse, tool_uses};
use super::commands::Refusal;
use super::inbox::Woke;
use super::{Session, SessionError, Totals, error_message};
use crate::frontend::EventKind;
use crate::provider::{
    Assembler, Capabilities, Completion, Limits, Message, ModelRequest, Outcome, ProviderError,
    Reasoning, Shown, StopReason as WireStop, Tags, ToolChoice,
};
use crate::record::{
    EngineError, ErrorClass, ErrorInfo, ModelOutput, Money, Op, RecordBody, RequestOutcome,
    RequestStarted, RequestStatus, StopReason, TurnEnd, Usage,
};
use crate::redact::Redactor;

/// The error an attempt records when the assembler dropped provider state
/// that carried a credential.
const OPAQUE_REFUSED: &str = "provider state carried a credential and was dropped";

/// Where a turn goes after a step.
pub(super) enum Next {
    /// The model's calls were answered, and it is asked again.
    Continue,
    End(TurnEnd),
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
struct Ended {
    status: RequestStatus,
    error: Option<ErrorInfo>,
    usage: Usage,
    stop: Option<WireStop>,
    /// What was accepted, complete or partial.
    completion: Option<Completion>,
    /// Set when the turn ends whatever the model asked for.
    end: Option<TurnEnd>,
    /// How long to wait before another attempt, when the retry policy
    /// allows one.
    retry: Option<Duration>,
}

impl Ended {
    /// How `outcome` settles, `next` being the attempt a retry would make
    /// and `jitter` the uniform value in −1 to 1 its backoff moves by.
    fn of(outcome: Outcome, redactor: &Redactor, next: u32, jitter: f64) -> Self {
        let (mut ended, opaque_refused) = match outcome {
            // Nothing after `Done` reaches the assembler from here, since
            // the stream is not read past it, so `after_done` is empty.
            Outcome::Done {
                completion,
                opaque_refused,
                after_done: _,
            } => (Self::done(completion), opaque_refused),
            Outcome::Failed {
                partial,
                error,
                opaque_refused,
            } => (
                Self::failed(partial, &error, redactor, next, jitter),
                opaque_refused,
            ),
        };
        if opaque_refused {
            // However the stream ended, the refusal is what the turn ends
            // on; what the attempt cost stands.
            ended.status = RequestStatus::Error;
            ended.error = Some(ErrorInfo {
                class: ErrorClass::Final,
                message: OPAQUE_REFUSED.to_owned(),
            });
            ended.end = Some(TurnEnd::Error);
            ended.retry = None;
        }
        ended
    }

    fn done(completion: Completion) -> Self {
        Self {
            status: RequestStatus::Completed,
            error: None,
            usage: completion.usage(),
            stop: completion.stop.clone(),
            end: None,
            retry: None,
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
        let retry = retryable.then(|| error.retry_delay(next, jitter)).flatten();
        let class = match error {
            ProviderError::Unsupported { .. } => ErrorClass::Unsupported,
            _ if retryable => ErrorClass::Retryable,
            _ => ErrorClass::Final,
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
        }
    }
}

impl Session {
    /// What the session model can take, by its adapter.
    pub(super) fn capabilities(&self) -> Capabilities {
        self.active.provider.capabilities(&self.active.model.model)
    }

    /// The request for the first attempt of `op`, carrying `messages`.
    pub(super) fn request(
        &self,
        messages: Vec<Message>,
        caps: &Capabilities,
        op: Op,
    ) -> ModelRequest {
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
                max_output_tokens: self.limits.max_output_tokens.min(caps.max_output),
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
    /// records what came of each attempt.
    pub(super) async fn step(
        &mut self,
        cancel: &CancellationToken,
        totals: &mut Totals,
    ) -> Result<Next, SessionError> {
        // A cancel already sent ends the turn before anything is sent.
        self.drain_inbox(Some(cancel))?;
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
            if self.offering.is_some() && !self.capabilities().tools {
                self.append(RecordBody::Error(EngineError {
                    class: Refusal::Unsupported.as_str().to_owned(),
                    message: "the model no longer takes the tools this turn offers".to_owned(),
                }))?;
                return Ok(Next::End(TurnEnd::Error));
            }
            self.append(RecordBody::RequestStarted(RequestStarted {
                op,
                attempt,
                endpoint: self.active.model.endpoint.to_string(),
                model: self.active.model.model.to_string(),
            }))?;
            if attempt == 1 {
                totals.steps += 1;
            }
            request.tags.attempt = attempt;
            let outcome = self.stream(request.clone(), cancel).await?;
            let ended = Ended::of(outcome, &self.redactor, attempt + 1, self.pause.jitter());
            let retry = ended.retry;
            let (next, calls) = self.record_outcome(op, attempt, ended, totals)?;
            let ran = match calls {
                Some(uses) => {
                    let stopping = !matches!(next, Next::Continue);
                    self.answer(uses, stopping, cancel).await?
                }
                None => Ran::Finished,
            };
            let next = Self::after_calls(next, ran, cancel.is_cancelled());
            let Some(delay) = retry else {
                return Ok(next);
            };
            if !self.wait(delay, cancel).await? {
                return Ok(Next::End(TurnEnd::Cancelled));
            }
            attempt += 1;
        }
    }

    /// Waits `delay` before a retry, acting on commands meanwhile; says
    /// whether the wait ran its course rather than being cancelled.
    async fn wait(
        &mut self,
        delay: Duration,
        cancel: &CancellationToken,
    ) -> Result<bool, SessionError> {
        let pause = Arc::clone(&self.pause);
        let mut slept = pause.sleep(delay);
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

    /// Streams `request` through the assembler, showing redacted text as it
    /// arrives and acting on commands, until the stream settles, ends or
    /// `cancel` fires. A command whose record cannot be written stops the
    /// session with the request open, for resume to settle.
    async fn stream(
        &mut self,
        request: ModelRequest,
        cancel: &CancellationToken,
    ) -> Result<Outcome, SessionError> {
        let Tags { op, attempt, .. } = request.tags;
        let redactor = Arc::clone(&self.redactor);
        let provider = Arc::clone(&self.active.provider);
        let mut assembler = Assembler::new(&redactor);
        let mut stream = provider.stream(request, cancel.clone());
        let mut cancelled = pin!(cancel.cancelled());
        loop {
            let woke = self
                .woken(cancelled.as_mut(), |cx| stream.as_mut().poll_next(cx))
                .await;
            let (shown, ended) = match woke {
                Woke::Other(Some(item)) => (assembler.push(item), false),
                Woke::Other(None) => (assembler.end(), true),
                Woke::Cancelled => (assembler.cancel(), true),
                Woke::Inbound(inbound) => {
                    self.handle(inbound, Some(cancel))?;
                    continue;
                }
            };
            for shown in shown {
                self.emit(match shown {
                    Shown::Text(text) => EventKind::TextDelta { op, attempt, text },
                    Shown::Reasoning(text) => EventKind::ReasoningDelta { op, attempt, text },
                });
            }
            // An adapter may keep a settled stream open; nothing it yields
            // could change the outcome, so the turn does not wait for it.
            if ended || assembler.is_settled() {
                return Ok(assembler.finish());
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
        let uses = match ended.completion {
            Some(completion) if !completion.content.is_empty() => {
                let stopping = ended.end.is_some();
                let uses = tool_uses(&completion.content, self.offering.as_ref(), stopping);
                self.write_output(op, attempt, completion)?;
                uses
            }
            _ => Vec::new(),
        };
        self.append(RecordBody::RequestOutcome(RequestOutcome {
            op,
            attempt,
            status: ended.status,
            error: ended.error,
            usage: ended.usage,
            cost_usd: cost,
            stop_reason: ended.stop.as_ref().map(StopReason::from),
        }))?;
        totals.add(ended.usage, cost)?;
        self.emit(EventKind::Meter(self.fold()?.spent));
        let called = !uses.is_empty();
        let next = match ended.end {
            Some(end) => Next::End(end),
            None if called => Next::Continue,
            None => Next::End(TurnEnd::Completed),
        };
        Ok((next, called.then_some(uses)))
    }

    /// What `usage` costs at the session model's prices; `None` when the
    /// model has none.
    fn cost(&self, usage: &Usage) -> Result<Option<Money>, SessionError> {
        self.active
            .prices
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
