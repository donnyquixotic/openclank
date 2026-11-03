//! One model step: the request a turn sends, each attempt's reservation
//! against the budget, the stream through the assembler, and the records of
//! what came back. A failed attempt that accepted nothing is retried as the
//! provider contract's policy allows, up to three attempts under one op; any
//! other failure ends the turn.

use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::calls::tool_uses;
use super::{Session, SessionError, Totals, add_cost};
use crate::frontend::{Command, EventKind};
use crate::provider::{
    Assembler, Cache, Capabilities, Completion, Limits, Message, ModelRequest, Outcome,
    ProviderError, Reasoning, Shown, StopReason as WireStop, StreamEvent, Tags, ToolChoice,
    bounded, screened_cut,
};
use crate::record::{
    Accounting, Cost, EngineError, ErrorClass, ErrorInfo, ModelOutput, Money, Op, Purpose,
    RecordBody, RequestOutcome, RequestReserved, RequestStatus, Role, Seq, StopReason, TurnEnd,
    Usage,
};
use crate::redact::Redactor;

/// The longest error message a request outcome holds, in bytes.
const MAX_ERROR_BYTES: usize = 4 * 1024;

/// The error an attempt records when the assembler dropped provider state
/// that carried a credential.
const OPAQUE_REFUSED: &str = "provider state carried a credential and was dropped";

/// Where a turn goes after a step.
pub(super) enum Next {
    /// The model's calls were answered, and it is asked again.
    Continue,
    End(TurnEnd),
}

/// What the stream yielded next, or what came first: the user's cancel, or
/// a command from the front-end, `None` once it dropped its sender.
enum Polled {
    Item(Result<StreamEvent, ProviderError>),
    Ended,
    Cancelled,
    Command(Option<Command>),
}

/// How an attempt ended, as its `request_outcome` records it.
struct Settled {
    status: RequestStatus,
    error: Option<ErrorInfo>,
    usage: Usage,
    accounting: Accounting,
    stop: Option<WireStop>,
    /// What was accepted, complete or partial.
    completion: Option<Completion>,
    /// Set when the turn ends whatever the model asked for.
    end: Option<TurnEnd>,
    /// How long to wait before another attempt, when D5's policy allows one.
    retry: Option<Duration>,
}

impl Settled {
    /// How `outcome` settles, `next` being the attempt a retry would make
    /// and `jitter` the uniform value in −1 to 1 its backoff moves by.
    fn of(outcome: Outcome, redactor: &Redactor, next: u32, jitter: f64) -> Self {
        let (mut settled, opaque_refused) = match outcome {
            Outcome::Done {
                completion,
                opaque_refused,
                ..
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
            settled.status = RequestStatus::Error;
            settled.error = Some(ErrorInfo {
                class: ErrorClass::Final,
                message: OPAQUE_REFUSED.to_owned(),
            });
            settled.end = Some(TurnEnd::Error);
            settled.retry = None;
        }
        settled
    }

    fn done(completion: Completion) -> Self {
        Self {
            status: RequestStatus::Completed,
            error: None,
            usage: completion.usage,
            accounting: if completion.usage.reported {
                Accounting::Settled
            } else {
                Accounting::Uncertain
            },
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
        let retry = error
            .retryable(partial.is_some())
            .then(|| error.retry_delay(next, jitter))
            .flatten();
        let class = match error {
            ProviderError::Unsupported { .. } => ErrorClass::Unsupported,
            _ if error.retryable(partial.is_some()) => ErrorClass::Retryable,
            _ => ErrorClass::Final,
        };
        Self {
            status: if cancelled {
                RequestStatus::Cancelled
            } else {
                RequestStatus::Error
            },
            error: (!cancelled).then(|| {
                let message = error.to_string();
                let message = screened_cut(redactor, &message, bounded(&message, MAX_ERROR_BYTES));
                ErrorInfo { class, message }
            }),
            usage: error.usage().settled(),
            accounting: error.accounting(),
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
        self.provider.capabilities(&self.model.model)
    }

    /// The request for the first attempt of `op`, carrying `messages`.
    pub(super) fn request(
        &self,
        messages: Vec<Message>,
        caps: &Capabilities,
        op: Op,
    ) -> ModelRequest {
        ModelRequest {
            model: self.model.clone(),
            system: self.system.clone(),
            messages,
            // No turn offers a tool yet.
            tools: Vec::new(),
            tool_choice: ToolChoice::None,
            effort: self.effort.filter(|_| caps.reasoning != Reasoning::None),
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

    /// Sends the turn's next request, retrying it as D5's policy allows, and
    /// records what came of each attempt.
    pub(super) async fn step(
        &mut self,
        cancel: &CancellationToken,
        totals: &mut Totals,
    ) -> Result<Next, SessionError> {
        // A cancel already sent ends the turn before anything is reserved.
        self.drain_inbox(Some(cancel))?;
        if cancel.is_cancelled() {
            return Ok(Next::End(TurnEnd::Cancelled));
        }
        let caps = self.capabilities();
        let op = self.writer.next_seq();
        let mut request = self.request(self.fold()?.conversation, &caps, op);
        let output_limit = self.provider.output_limit(&request);
        if output_limit > caps.max_output {
            self.append(RecordBody::Error(EngineError {
                class: "unsupported".to_owned(),
                message: format!(
                    "the output limit of {output_limit} tokens passes the model's {}",
                    caps.max_output
                ),
                op: None,
            }))?;
            return Ok(Next::End(TurnEnd::Error));
        }
        let estimate = self.provider.estimate_input_tokens(&request).tokens;
        let reservation = self
            .prices
            .reservation(estimate, output_limit, caps.cache == Cache::Breakpoints)
            .ok_or(SessionError::Money)?;
        // The policy's delay is `None` past the last attempt, which bounds
        // this loop.
        let mut attempt = 1;
        loop {
            let Some(spent) = self.reserve(op, attempt, reservation, output_limit)? else {
                return Ok(Next::End(TurnEnd::Budget));
            };
            if attempt == 1 {
                totals.steps += 1;
            }
            request.tags.attempt = attempt;
            let outcome = self.stream(request.clone(), cancel).await?;
            let settled = Settled::of(outcome, &self.redactor, attempt + 1, self.pause.jitter());
            let retry = settled.retry;
            let next = self.record_outcome(op, attempt, settled, reservation, totals, spent)?;
            let Some(delay) = retry else {
                return Ok(next);
            };
            if !self.wait(delay, cancel).await? {
                return Ok(Next::End(TurnEnd::Cancelled));
            }
            attempt += 1;
        }
    }

    /// Writes the reservation of one attempt and returns what the session
    /// had spent before it, or `None` when the budget cannot cover it,
    /// counting charged and uncertain spending as recorded so far.
    fn reserve(
        &mut self,
        op: Op,
        attempt: u32,
        reservation: Money,
        output_limit: u32,
    ) -> Result<Option<Cost>, SessionError> {
        let ledger = self.fold()?.ledger;
        let committed = ledger.committed().ok_or(SessionError::Money)?;
        let remaining = match self.budget {
            Some(limit) => Some(
                limit
                    .checked_sub(committed)
                    .ok_or(SessionError::Money)?
                    .max(Money::ZERO),
            ),
            None => None,
        };
        if remaining.is_some_and(|left| reservation > left) {
            return Ok(None);
        }
        self.append(RecordBody::RequestReserved(RequestReserved {
            op,
            attempt,
            purpose: Purpose::Turn,
            role: Role::Implementer,
            endpoint: self.model.endpoint.0.clone(),
            model: self.model.model.0.clone(),
            reservation_usd: reservation,
            budget_remaining_usd: remaining,
            prefix_hash: self.prefix_hash(),
            output_limit,
        }))?;
        Ok(Some(Cost {
            charged: ledger.charged,
            uncertain: ledger.uncertain,
        }))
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
            let polled = poll_fn(|cx| {
                if cancelled.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(None);
                }
                if let Some(inbox) = self.inbox.as_mut()
                    && let Poll::Ready(command) = inbox.poll_recv(cx)
                {
                    return Poll::Ready(Some(Some(command)));
                }
                slept.as_mut().poll(cx).map(|()| Some(None))
            })
            .await;
            match polled {
                None => return Ok(false),
                Some(None) => return Ok(true),
                Some(Some(command)) => {
                    if command.is_none() {
                        self.inbox = None;
                    }
                    self.handle(command, Some(cancel))?;
                }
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
        let provider = Arc::clone(&self.provider);
        let mut assembler = Assembler::new(&redactor);
        let mut stream = provider.stream(request, cancel.clone());
        let mut cancelled = pin!(cancel.cancelled());
        loop {
            let polled = poll_fn(|cx| {
                if cancelled.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Polled::Cancelled);
                }
                if let Some(inbox) = self.inbox.as_mut()
                    && let Poll::Ready(command) = inbox.poll_recv(cx)
                {
                    return Poll::Ready(Polled::Command(command));
                }
                stream
                    .as_mut()
                    .poll_next(cx)
                    .map(|item| item.map_or(Polled::Ended, Polled::Item))
            })
            .await;
            let (shown, ended) = match polled {
                Polled::Item(item) => (assembler.push(item), false),
                Polled::Ended => (assembler.end(), true),
                Polled::Cancelled => (assembler.cancel(), true),
                Polled::Command(command) => {
                    if command.is_none() {
                        self.inbox = None;
                    }
                    self.handle(command, Some(cancel))?;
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

    /// Writes the attempt's output and outcome, then answers its calls, and
    /// says where the turn goes. `spent` is the session's spending before
    /// this attempt.
    fn record_outcome(
        &mut self,
        op: Op,
        attempt: u32,
        settled: Settled,
        reservation: Money,
        totals: &mut Totals,
        spent: Cost,
    ) -> Result<Next, SessionError> {
        let cost = self.cost(settled.accounting, &settled.usage, reservation)?;
        let (uses, output) = match settled.completion {
            Some(completion) if !completion.content.is_empty() => {
                let uses = tool_uses(&completion.content);
                (uses, Some(self.write_output(op, attempt, completion)?))
            }
            _ => (Vec::new(), None),
        };
        self.append(RecordBody::RequestOutcome(RequestOutcome {
            op,
            attempt,
            status: settled.status,
            error: settled.error,
            usage: settled.usage,
            accounting: settled.accounting,
            cost_usd: cost,
            stop_reason: settled.stop.as_ref().map(StopReason::from),
        }))?;
        totals.add(settled.usage, cost)?;
        self.emit(EventKind::Meter(add_cost(spent, cost)?));
        let called = !uses.is_empty();
        if let Some(output) = output {
            self.answer(output, uses)?;
        }
        Ok(match settled.end {
            Some(end) => Next::End(end),
            None if called => Next::Continue,
            None => Next::End(TurnEnd::Completed),
        })
    }

    /// What an attempt costs: nothing when it never left the host, its usage
    /// at the model's prices when that was reported, and otherwise its whole
    /// reservation, kept as uncertain.
    fn cost(
        &self,
        accounting: Accounting,
        usage: &Usage,
        reservation: Money,
    ) -> Result<Cost, SessionError> {
        Ok(match accounting {
            Accounting::Released => Cost::default(),
            Accounting::Settled => Cost {
                charged: self.prices.cost(usage).ok_or(SessionError::Money)?,
                uncertain: Money::ZERO,
            },
            Accounting::Uncertain | Accounting::Interrupted => Cost {
                charged: Money::ZERO,
                uncertain: reservation,
            },
        })
    }

    fn write_output(
        &mut self,
        op: Op,
        attempt: u32,
        completion: Completion,
    ) -> Result<Seq, SessionError> {
        self.append(RecordBody::ModelOutput(ModelOutput {
            op,
            attempt,
            truncated_output: completion.stop == Some(WireStop::MaxTokens),
            partial: completion.partial,
            content: completion.content.into_iter().map(Into::into).collect(),
        }))
    }
}
