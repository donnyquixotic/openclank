//! The session loop: the engine task that turns user input into turns.
//!
//! A turn delivers the waiting inputs, then runs model steps until the model
//! answers without calling a tool, a step fails, the budget or the step limit
//! trips, or the user cancels. Every record goes through the session's one
//! writer and out as an event, and the conversation each request carries is
//! the replay fold of those records, so a live model sees exactly what a
//! resumed one would. A turn offers no tool: every call a model makes is
//! answered as not offered, and nothing runs.

mod calls;
mod commands;
mod inbox;
mod model;
mod step;

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::mpsc::Receiver;
use tokio_util::sync::CancellationToken;

use crate::frontend::{Command, Event, EventKind};
use crate::provider::{Limits, ModelRef, Prices, Provider, SystemBlock};
use crate::record::{
    Bindings, ContentHash, ContextSummary, Cost, InputSource, InputState, LedgerOverflow,
    MAX_INLINE_BYTES, Money, Policy, Record, RecordBody, Replay, Seq, TurnEnd, TurnFinished,
    TurnStarted, Usage, UserInput, WriteError, Writer, fitting,
};
use crate::redact::{Redactor, bounded, screened_cut};
pub use calls::Registry;
pub use commands::Ending;
use model::Active;
pub use model::{ModelUnavailable, Models, Opened};

/// The longest error message a record holds, in bytes, before it is
/// escaped; escaped and redacted, it stays far under the line bound.
const MAX_ERROR_BYTES: usize = 4 * 1024;

/// `message` as an error record holds it: redacted whole, cut to
/// [`MAX_ERROR_BYTES`], and withheld when the cut leaves a credential's
/// shape. Redacting first matters, since a cut through a known value leaves
/// a part of it that no redaction recognizes.
fn error_message(redactor: &Redactor, message: &str) -> String {
    let redacted = redactor.redact(message);
    screened_cut(redactor, &redacted, bounded(&redacted, MAX_ERROR_BYTES))
}

/// The bytes `value` takes as a record's JSON, before any spill; `usize::MAX`
/// for one that cannot be serialized, which no bound admits.
fn recorded_len(value: &(impl Serialize + ?Sized)) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |json| json.len())
}

/// Receives every event the session emits, in order.
pub type EventSink = Box<dyn FnMut(Event) + Send>;

/// How the session waits before retrying a request: the binary waits on its
/// runtime's clock, and a test waits no time at all.
pub trait Pause: Send + Sync {
    /// A future that completes after `duration`.
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>>;

    /// A value uniform in −1 to 1, which moves a backoff by up to thirty
    /// percent.
    fn jitter(&self) -> f64;
}

/// What a session starts with.
pub struct Setup {
    /// The first policy snapshot, assembled by the caller from its sources.
    pub policy: Policy,
    /// The first model bindings; the session model is the one every turn
    /// uses, and the session budget is checked before every request.
    pub bindings: Bindings,
    /// The adapter for the session model's endpoint.
    pub provider: Arc<dyn Provider>,
    /// The session model's prices; a local model's are zero.
    pub prices: Prices,
    /// Opens the models the session can switch to.
    pub models: Arc<dyn Models>,
    /// The system prompt every request starts with.
    pub system: Vec<SystemBlock>,
    /// The bounds of every request; the output limit is lowered to what the
    /// model can produce.
    pub limits: Limits,
    /// The most model requests one turn makes.
    pub max_steps: u32,
    /// The tools this build has, which a call's answer names.
    pub tools: Registry,
    /// How a retry waits.
    pub pause: Arc<dyn Pause>,
}

/// Why the session could not go on.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// The record could not be written; a damaged writer appends nothing
    /// further, and the next open repairs the file.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// The input's text, redacted and escaped, passes the inline bound;
    /// nothing was written.
    #[error("the input is {bytes} bytes as recorded, over the {MAX_INLINE_BYTES} byte limit")]
    InputTooLarge {
        /// As the record would hold it.
        bytes: usize,
    },
    /// A turn started with no input waiting.
    #[error("no input is waiting for a turn")]
    NoInput,
    /// A turn is still open, because an earlier one ended in an error.
    #[error("turn {0} is still open")]
    TurnOpen(u32),
    /// The writer already holds records past its header: a session starts
    /// only on a new one.
    #[error("the session already holds records")]
    NotFresh,
    /// The provider serves a different endpoint than the bindings name.
    #[error("the provider serves {served}, and the session model is on {bound}")]
    WrongEndpoint {
        /// What the provider serves.
        served: String,
        /// What the bindings name.
        bound: String,
    },
    /// A cost, a reservation or the ledger passes the range of money.
    #[error("the amount exceeds the range of money")]
    Money,
}

impl From<LedgerOverflow> for SessionError {
    fn from(_: LedgerOverflow) -> Self {
        Self::Money
    }
}

/// One session, driven by its engine task.
pub struct Session {
    writer: Writer,
    /// Every record this process wrote, which the fold reads.
    records: Vec<Record>,
    events: EventSink,
    redactor: Arc<Redactor>,
    /// The model every step of the running turn uses.
    active: Active,
    models: Arc<dyn Models>,
    /// Set by a switch, and taken by the next turn.
    next: Option<Active>,
    budget: Option<Money>,
    system: Vec<SystemBlock>,
    limits: Limits,
    max_steps: u32,
    tools: Registry,
    pause: Arc<dyn Pause>,
    /// The `policy` record every turn runs under.
    policy: Seq,
    /// The `bindings` record every turn runs under.
    bindings: Seq,
    /// What the front-end sends, once [`Session::run`] drives the session;
    /// `None` before, and after the front-end dropped its sender.
    inbox: Option<Receiver<Command>>,
    /// Set by a quit: no further turn starts.
    quitting: bool,
    ending: Ending,
    /// Whether this run recorded any input yet.
    received_input: bool,
}

/// What a turn spent, for its `turn_finished`.
#[derive(Default)]
struct Totals {
    steps: u32,
    usage: Usage,
    cost: Cost,
}

impl Totals {
    fn add(&mut self, usage: Usage, cost: Cost) -> Result<(), SessionError> {
        self.usage = Usage {
            input: self.usage.input.saturating_add(usage.input),
            output: self.usage.output.saturating_add(usage.output),
            cache_read: self.usage.cache_read.saturating_add(usage.cache_read),
            cache_write: self.usage.cache_write.saturating_add(usage.cache_write),
            reported: self.usage.reported || usage.reported,
        };
        self.cost = add_cost(self.cost, cost)?;
        Ok(())
    }
}

fn add_cost(total: Cost, more: Cost) -> Result<Cost, SessionError> {
    Ok(Cost {
        charged: total
            .charged
            .checked_add(more.charged)
            .ok_or(SessionError::Money)?,
        uncertain: total
            .uncertain
            .checked_add(more.uncertain)
            .ok_or(SessionError::Money)?,
    })
}

impl Session {
    /// Starts a new session on `writer`, recording its first policy and
    /// bindings.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NotFresh`] for a writer that holds records past
    /// its header and [`SessionError::WrongEndpoint`] when the provider is not
    /// the session model's, each with nothing written, and
    /// [`SessionError::Write`] when a record cannot be written.
    pub fn start(writer: Writer, setup: Setup, events: EventSink) -> Result<Self, SessionError> {
        // Every decision folds the records this process wrote, so a session
        // with earlier ones would lose its conversation and its spending.
        if writer.next_seq() != Seq(2) {
            return Err(SessionError::NotFresh);
        }
        let model = &setup.bindings.session_model;
        let served = setup.provider.endpoint();
        if served.0 != model.endpoint {
            return Err(SessionError::WrongEndpoint {
                served: served.0.clone(),
                bound: model.endpoint.clone(),
            });
        }
        let mut session = Self {
            redactor: Arc::clone(writer.redactor()),
            writer,
            records: Vec::new(),
            events,
            active: Active {
                model: ModelRef::from(model),
                effort: model.effort,
                provider: setup.provider,
                prices: setup.prices,
            },
            budget: setup.bindings.budgets.session_usd,
            models: setup.models,
            next: None,
            system: setup.system,
            limits: setup.limits,
            max_steps: setup.max_steps,
            tools: setup.tools,
            pause: setup.pause,
            policy: Seq(0),
            bindings: Seq(0),
            inbox: None,
            quitting: false,
            ending: Ending::Interactive,
            received_input: false,
        };
        session.policy = session.append(RecordBody::Policy(setup.policy))?;
        session.bindings = session.append(RecordBody::Bindings(setup.bindings))?;
        Ok(session)
    }

    /// Records input from the user, which the next turn delivers.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::InputTooLarge`] with nothing written when the
    /// text, as the record would hold it, passes the inline bound, and
    /// [`SessionError::Write`] when the record cannot be written.
    pub fn submit(&mut self, text: String, source: InputSource) -> Result<Seq, SessionError> {
        self.record_input(text, source, InputState::Immediate)
    }

    /// Records input, as it arrived between turns or while one ran.
    fn record_input(
        &mut self,
        text: String,
        source: InputSource,
        state: InputState,
    ) -> Result<Seq, SessionError> {
        // A `user_input` text never spills, so the bound is checked on what
        // the line will carry: redacted, then escaped.
        let bytes = recorded_len(self.redactor.redact(&text).as_ref());
        if bytes > MAX_INLINE_BYTES {
            return Err(SessionError::InputTooLarge { bytes });
        }
        self.append(RecordBody::UserInput(UserInput {
            text,
            attachments: Vec::new(),
            images: Vec::new(),
            source,
            state,
        }))
    }

    /// Runs one turn: delivers the oldest waiting inputs that fit the list
    /// bound, then steps until the turn ends, and records how it ended.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NoInput`] or [`SessionError::TurnOpen`] with
    /// nothing written. Any other error leaves the turn open, and the session
    /// starts no further turn: the caller ends the process, and resume
    /// settles what the turn left.
    pub async fn run_turn(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<TurnFinished, SessionError> {
        let replay = self.fold()?;
        if let Some(turn) = replay.open_turn {
            return Err(SessionError::TurnOpen(turn));
        }
        let mut inputs = replay.queued_inputs;
        inputs.truncate(fitting(&inputs));
        if inputs.is_empty() {
            return Err(SessionError::NoInput);
        }
        self.take_next_model();
        let turn = replay.turn + 1;
        self.start_turn(turn, inputs)?;
        let mut totals = Totals::default();
        let reason = loop {
            if totals.steps == self.max_steps {
                break TurnEnd::MaxSteps;
            }
            if let step::Next::End(reason) = self.step(cancel, &mut totals).await? {
                break reason;
            }
        };
        let finished = TurnFinished {
            turn,
            reason,
            steps: totals.steps,
            usage: totals.usage,
            cost_usd: totals.cost,
        };
        self.append(RecordBody::TurnFinished(finished))?;
        Ok(finished)
    }

    /// Writes the `turn_started` that delivers `inputs`, its context sized
    /// by the request the turn's first step will send.
    fn start_turn(&mut self, turn: u32, inputs: Vec<Seq>) -> Result<(), SessionError> {
        let mut started = TurnStarted {
            turn,
            inputs,
            policy: self.policy,
            bindings: self.bindings,
            depth: 0,
            context: ContextSummary {
                prefix_hash: self.prefix_hash(),
                estimated_tokens: 0,
            },
        };
        // The fold delivers inputs only at their `turn_started`, so the size
        // is measured with a copy of this one in place, then taken out again.
        self.records.push(Record {
            seq: self.writer.next_seq(),
            at: String::new(),
            body: RecordBody::TurnStarted(started.clone()),
            redacted: false,
        });
        let replay = self.fold();
        self.records.pop();
        let request = self.request(replay?.conversation, &self.capabilities(), Seq(0));
        started.context.estimated_tokens =
            self.active.provider.estimate_input_tokens(&request).tokens;
        self.append(RecordBody::TurnStarted(started))?;
        Ok(())
    }

    /// The hash of the stable prefix every request starts with.
    fn prefix_hash(&self) -> ContentHash {
        let prefix: String = self
            .system
            .iter()
            .map(|block| block.text.as_str())
            .collect();
        ContentHash::of(prefix.as_bytes())
    }

    /// The state the records written so far describe.
    fn fold(&self) -> Result<Replay, SessionError> {
        Ok(Replay::fold(&self.records, &self.writer.payloads())?)
    }

    /// Writes a record, keeps it for the fold, and emits it.
    fn append(&mut self, body: RecordBody) -> Result<Seq, SessionError> {
        let appended = self.writer.append(body)?;
        let seq = appended.seq;
        self.records.push(appended.record.clone());
        self.emit(EventKind::Record(Box::new(appended)));
        Ok(seq)
    }

    fn emit(&mut self, kind: EventKind) {
        (self.events)(Event {
            session: self.writer.session(),
            depth: 0,
            kind,
        });
    }
}

#[cfg(test)]
mod tests;
