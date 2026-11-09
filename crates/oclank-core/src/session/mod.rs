//! The session loop: the engine task that turns user input into turns.
//!
//! A turn delivers the waiting inputs, then runs model steps until the model
//! answers without calling a tool, a step fails, the budget or the step limit
//! trips, or the user cancels. Every record goes through the session's one
//! writer and out as an event, and the conversation each request carries is
//! the replay fold of those records, so a live model sees exactly what a
//! resumed one would. A turn offers the read tools its backend performs,
//! frozen when it starts; a call is admitted by its disposition, the exact
//! offered name, its schema and its permission, in that order.

mod admit;
mod calls;
mod commands;
mod inbox;
mod model;
mod step;
mod worker;

use std::pin::Pin;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::mpsc::Receiver;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::frontend::{Command, Event, EventKind};
use crate::provider::{EndpointId, IdError, Limits, ModelRef, Prices, Provider, SystemBlock};
use crate::record::{
    Bindings, ContentHash, ContextSummary, Cost, EngineError, InputSource, InputState,
    LedgerOverflow, MAX_INLINE_BYTES, Money, OfferedTools, OfferedToolsError, Policy, Record,
    RecordBody, Replay, Seq, TurnEnd, TurnFinished, TurnStarted, Usage, UserInput, WriteError,
    Writer, fitting,
};
use crate::redact::{Redactor, bounded, screened_cut};
use crate::tools::{ReadBackend, ReadFailure, Stop, Stopped};
use calls::Offering;
pub use calls::Registry;
pub use commands::Ending;
use model::Active;
pub use model::{ModelUnavailable, Models, Opened};

/// The longest the repository guidance of a turn's start may take to read.
const GUIDANCE_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest error message a record holds, in bytes, before it is
/// escaped; escaped and redacted, it stays far under the line bound.
const MAX_ERROR_BYTES: usize = 4 * 1024;

/// `message` as an error record holds it: redacted whole, cut to
/// [`MAX_ERROR_BYTES`], and withheld when the cut leaves a credential's
/// shape. Redacting first matters, since a cut through a known value leaves
/// a part of it that no redaction recognizes. The record's `redacted` flag
/// then reports only the writer's own pass, which finds nothing more here.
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
    /// The system prompt every request starts with; a turn's repository
    /// guidance goes before its last block, the role and style.
    pub system: Vec<SystemBlock>,
    /// The bounds of every request; the output limit is lowered to what the
    /// model can produce.
    pub limits: Limits,
    /// The most model requests one turn makes.
    pub max_steps: u32,
    /// The tools this build has, which a call's answer names.
    pub tools: Registry,
    /// The confined file access the read tools run on; without one, a turn
    /// offers no tool.
    pub reads: Option<Arc<dyn ReadBackend>>,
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
        /// From [`Provider::endpoint`].
        served: EndpointId,
        /// From the session model the bindings name, or would name after a
        /// switch.
        bound: EndpointId,
    },
    /// The session model's binding names no model this build can use.
    #[error("the session model: {0}")]
    Binding(#[from] IdError),
    /// Repository guidance that applies to the turn cannot be read whole;
    /// no turn started and the input stays queued.
    #[error("repository guidance: {0}")]
    Guidance(String),
    /// A read's worker ended without its message; the operation stays
    /// open for resume to settle.
    #[error("a read's worker stopped without reporting")]
    ReadWorker,
    /// No thread could be started for a read; its call stays open for
    /// resume to settle.
    #[error("a read's worker could not start: {0}")]
    ReadThread(#[source] std::io::Error),
    /// The turn's offered tool names cannot be recorded.
    #[error("the offered tools: {0}")]
    Offering(#[from] OfferedToolsError),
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
    /// The running turn's prefix: the system prompt with its guidance.
    prefix: Vec<SystemBlock>,
    limits: Limits,
    max_steps: u32,
    tools: Registry,
    reads: Option<Arc<dyn ReadBackend>>,
    /// The running turn's tools; set when a turn starts.
    offering: Option<Offering>,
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
    /// Set when guidance refused a turn, so queued input waits for the
    /// user's next command instead of being retried at once.
    held: bool,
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
        self.usage = self.usage.saturating_add(usage);
        self.cost = self.cost.checked_add(cost).ok_or(SessionError::Money)?;
        Ok(())
    }
}

impl Session {
    /// Starts a new session on `writer`, recording its first policy and
    /// bindings.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NotFresh`] for a writer that holds records past
    /// its header, [`SessionError::Binding`] when the session model's names
    /// are not identifiers, and [`SessionError::WrongEndpoint`] when the
    /// provider is not the session model's, each with nothing written, and
    /// [`SessionError::Write`] when a record cannot be written.
    pub fn start(writer: Writer, setup: Setup, events: EventSink) -> Result<Self, SessionError> {
        // Every decision folds the records this process wrote, so a session
        // with earlier ones would lose its conversation and its spending.
        if writer.next_seq() != Seq(2) {
            return Err(SessionError::NotFresh);
        }
        let model = &setup.bindings.session_model;
        let model_ref = ModelRef::try_from(model)?;
        let served = setup.provider.endpoint();
        if *served != model_ref.endpoint {
            return Err(SessionError::WrongEndpoint {
                served: served.clone(),
                bound: model_ref.endpoint,
            });
        }
        let mut session = Self {
            redactor: Arc::clone(writer.redactor()),
            writer,
            records: Vec::new(),
            events,
            active: Active {
                model: model_ref,
                effort: model.effort,
                provider: setup.provider,
                prices: setup.prices,
            },
            budget: setup.bindings.budgets.session_usd,
            models: setup.models,
            next: None,
            prefix: setup.system.clone(),
            system: setup.system,
            limits: setup.limits,
            max_steps: setup.max_steps,
            tools: match &setup.reads {
                Some(backend) => setup.tools.with_reads(backend.as_ref()),
                None => setup.tools,
            },
            reads: setup.reads,
            offering: None,
            pause: setup.pause,
            policy: Seq(0),
            bindings: Seq(0),
            inbox: None,
            quitting: false,
            ending: Ending::Interactive,
            received_input: false,
            held: false,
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
    /// nothing written, and [`SessionError::Guidance`] after its error
    /// record with no turn started and the input still queued, for a later
    /// attempt. Any other error leaves the turn open, and the session starts
    /// no further turn: the caller ends the process, and resume settles what
    /// the turn left.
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
        // A model switched while guidance loads still applies to this turn,
        // its requests and its recorded bindings alike.
        self.load_guidance(cancel).await?;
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

    /// Freezes the turn's offering and writes the `turn_started` that
    /// delivers `inputs`, its context sized by the request the turn's first
    /// step will send. A model that takes no tools is offered none.
    fn start_turn(&mut self, turn: u32, inputs: Vec<Seq>) -> Result<(), SessionError> {
        self.offering = self
            .reads
            .as_ref()
            .filter(|_| self.capabilities().tools)
            .and_then(Offering::of);
        let names = self.offering.as_ref().map(Offering::names);
        let mut started = TurnStarted {
            tools: Some(OfferedTools::new(names.unwrap_or_default())?),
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

    /// Sets the turn's prefix to the system prompt with the backend's
    /// guidance before its last block, or refuses the turn with a bounded
    /// error record when that guidance cannot be read. The guidance is read
    /// on a worker while the front-end is served; a cancel meanwhile leaves
    /// the prefix without it, for a turn that ends before any request.
    async fn load_guidance(&mut self, cancel: &CancellationToken) -> Result<(), SessionError> {
        self.prefix.clone_from(&self.system);
        let Some(reads) = self.reads.clone() else {
            return Ok(());
        };
        let stop = Stop::new(cancel.clone(), Instant::now() + GUIDANCE_TIMEOUT);
        let (sender, mut receiver) = oneshot::channel();
        let thread = thread::Builder::new()
            .name("oclank-guidance".to_owned())
            .spawn(move || {
                sender.send(reads.turn_guidance(&stop)).ok();
            })
            .map_err(SessionError::ReadThread)?;
        let loaded = self.wait_for(cancel, &mut receiver).await;
        // The thread sent its result or ended without one, which the wait
        // already reports.
        thread.join().ok();
        let loaded = loaded?;
        // A cancel that arrived while the load finished still wins.
        if cancel.is_cancelled() {
            return Ok(());
        }
        match loaded {
            Ok(guidance) if guidance.is_empty() => Ok(()),
            Ok(guidance) => {
                let at = self.prefix.len().saturating_sub(1);
                self.prefix.insert(
                    at,
                    SystemBlock {
                        text: guidance,
                        cache_boundary: false,
                    },
                );
                Ok(())
            }
            Err(ReadFailure::Stopped(Stopped::Cancelled)) => Ok(()),
            Err(failure) => {
                let message = error_message(&self.redactor, &failure.to_string());
                self.append(RecordBody::Error(EngineError {
                    class: "pre_execution".to_owned(),
                    message: message.clone(),
                    op: None,
                }))?;
                Err(SessionError::Guidance(message))
            }
        }
    }

    /// The hash of the stable prefix every request starts with.
    fn prefix_hash(&self) -> ContentHash {
        let prefix: String = self
            .prefix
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
