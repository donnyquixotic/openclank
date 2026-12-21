//! The session loop: the engine task that turns user input into turns.
//!
//! A turn delivers the waiting inputs, then runs model steps until the model
//! answers without calling a tool, a step fails, or the user cancels.
//! Every record goes through the session's one writer and out as an event, and the conversation each request carries is
//! the fold of those records, so a live model sees exactly what a resumed
//! one would. A turn reloads the permission rules, finds the skills and
//! agents again, and offers the tools its backends perform and its mode
//! allows, frozen when it starts; a call is admitted by its disposition,
//! the exact offered name, its schema and its permission, in that order.

mod admit;
mod approval;
mod calls;
mod change_display;
mod commands;
use crate::tools::mcp::McpServers;
use crate::tools::web_fetch::Fetcher;
use commands::Refusal;
use std::num::NonZeroUsize;
mod attach;
mod background;
pub use background::{DEFAULT_MAX_AGENTS, MOST_AGENTS};
mod background_command;
mod bound;
mod compact;
mod delegate;
mod diff;
mod edit;
mod error;
mod fork;
mod found;
mod goal;
mod hooks;
mod inbox;
mod limit;
mod mcp;
mod model;
mod permissions;
mod plan;
mod queue;
mod read_output;
mod resume;
mod shell;
mod step;
#[cfg(feature = "test-support")]
pub mod test_support;
mod turn;
mod undo;
mod user_command;
mod web_fetch;
mod worker;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::mpsc::Receiver;
use tokio_util::sync::CancellationToken;

use crate::agents::Agents;
use crate::frontend::{Command, Event, EventKind};
use crate::permissions::{RuleFiles, Rules, Written};
use crate::provider::{EndpointId, IdError, Limits, ModelRef, Prices, Provider, SystemBlock};
use crate::record::{
    Binding, ChildOf, Conversation, Header, InputSource, InputState, ModeSet, Money, Op,
    PermissionMode, Record, RecordBody, SCHEMA, Seq, SkillLoaded, Spending, SpendingOverflow,
    StoreError, Usage, UserInput, Writer,
};
use crate::redact::Redactor;
use crate::skills::{Folders, Skills};
use crate::tools::FileTools;
use calls::{Offering, Registry, registry};
pub use commands::Ending;
use error::error_message;
pub use goal::MAX_CONDITION_CHARS;
use model::{Active, RoleModels};
pub use model::{ModelUnavailable, Models, Opened, Roles};
pub use plan::IMPLEMENT;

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

/// What a session starts or resumes with.
pub struct Setup {
    /// The directory the session works in, as its header records it.
    pub workspace: String,
    /// The permission mode until the user switches it.
    pub mode: PermissionMode,
    /// The rules in force until the first turn reloads them.
    pub rules: Rules,
    /// Where each turn reloads the rules from and "always" saves them;
    /// without it the rules stay as given and "always" is not offered.
    pub rule_files: Option<RuleFiles>,
    /// The session model, which every turn uses until a switch.
    pub model: Binding,
    /// The adapter for the session model's endpoint.
    pub provider: Arc<dyn Provider>,
    /// The session model's prices; `None` when it has none.
    pub prices: Option<Prices>,
    /// Opens the models the session can switch to.
    pub models: Arc<dyn Models>,
    /// The system prompt every request starts with; a turn's repository
    /// guidance goes before its last block, the role and style.
    pub system: Vec<SystemBlock>,
    /// The bounds of every request; the output limit is lowered to what the
    /// model can produce.
    pub limits: Limits,
    /// The file tools; without them, a turn offers none.
    pub files: Option<Arc<FileTools>>,
    /// The process adapter; without it, a turn offers no shell.
    pub shell: Option<Arc<dyn crate::tools::command::CommandBackend>>,
    /// The page fetcher; without it, a turn offers no `web_fetch`.
    pub fetcher: Option<Arc<dyn Fetcher>>,
    /// The MCP servers started for the session; without them, a turn
    /// offers no server's tool.
    pub mcp: Option<Arc<dyn McpServers>>,
    /// The skills the prompt lists and `/name` invokes.
    pub skills: Skills,
    /// The agents `delegate` hands tasks to; with none, or without the file
    /// tools, a turn offers no `delegate`.
    pub agents: Agents,
    /// Where each turn finds the skills and agents again.
    pub folders: Option<Folders>,
    /// Why each file was left out of the skills and agents given, as said
    /// already; a turn notes only new ones.
    pub left_out: Vec<String>,
    /// The models for planning and for agents beside the session's own.
    pub roles: Roles,
    /// Your hooks, from your own configuration.
    pub hooks: Arc<crate::hooks::Hooks>,
    /// Runs them; `None` where none can run.
    pub hook_runner: Option<Arc<dyn crate::hooks::HookRunner>>,
    /// The most background agents that run at once.
    pub max_agents: NonZeroUsize,
    /// How a retry waits.
    pub pause: Arc<dyn Pause>,
}

/// Why the session could not go on.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// A record could not be written; the session stops, and the next open
    /// repairs the file.
    #[error(transparent)]
    Write(#[from] StoreError),
    /// A turn started with no input waiting.
    #[error("no input is waiting for a turn")]
    NoInput,
    /// A turn is still open, because an earlier one ended in an error.
    #[error("turn {0} is still open")]
    TurnOpen(u32),
    /// A new session starts only on an empty file.
    #[error("the session already holds records")]
    NotFresh,
    /// The provider serves a different endpoint than the session model is
    /// on.
    #[error("the provider serves {served}, and the session model is on {bound}")]
    WrongEndpoint {
        /// From [`Provider::endpoint`].
        served: EndpointId,
        /// From the session model, or the one a switch would bind.
        bound: EndpointId,
    },
    /// The session model's binding names no model this build can use.
    #[error("the session model: {0}")]
    Binding(#[from] IdError),
    /// A tool's worker ended without its message; the operation stays
    /// open, and resume records it as interrupted.
    #[error("a tool's worker stopped without reporting")]
    ToolWorker,
    /// No thread could be started for a tool; its call stays open, and
    /// resume records it as not run.
    #[error("a tool's worker could not start: {0}")]
    ToolThread(#[source] std::io::Error),
    /// A cost or the session's spending passes the range of money.
    #[error("the amount exceeds the range of money")]
    Money,
}

impl From<SpendingOverflow> for SessionError {
    fn from(_: SpendingOverflow) -> Self {
        Self::Money
    }
}

/// One session, driven by its engine task.
pub struct Session {
    writer: Writer,
    /// The digest of the call being answered, which its approval carries.
    call: u64,
    /// The directory the session works in, as its header records it.
    workspace: String,
    /// Every record of the session, which the fold reads.
    records: Vec<Record>,
    /// Shared with the sessions of the agents it delegates to, whose
    /// events go out beside its own.
    events: Arc<Mutex<EventSink>>,
    redactor: Arc<Redactor>,
    /// The model every step of the running turn uses.
    active: Active,
    /// The session's model, which `/model` switches.
    implementer: Active,
    /// The roles' models, opened as the session starts or resumes.
    roles: RoleModels,
    models: Arc<dyn Models>,
    /// Set by a switch, and taken by the next turn.
    next: Option<Active>,
    system: Vec<SystemBlock>,
    /// The running turn's prefix: the system prompt with its guidance.
    prefix: Vec<SystemBlock>,
    /// About how many tokens the system prompt and tools of the last
    /// completed request took; `None` before the first.
    prefix_measured: Option<u64>,
    limits: Limits,
    tools: Registry,
    files: Option<Arc<FileTools>>,
    shell: Option<Arc<dyn crate::tools::command::CommandBackend>>,
    fetcher: Option<Arc<dyn Fetcher>>,
    mcp: Option<Arc<dyn McpServers>>,
    skills: Skills,
    agents: Agents,
    folders: Option<Folders>,
    left_out: Vec<String>,
    /// The tools a delegated agent may use, from
    /// [`TOOLS`](crate::agents::TOOLS); `None` for every tool.
    agent_tools: Option<Vec<&'static str>>,
    /// The call that started this session, for a delegated agent's, whose
    /// turn keeps the rules it was given instead of reading the files.
    parent: Option<ChildOf>,
    /// The `!command` inputs submitted to this process, as typed.
    typed: HashMap<Seq, String>,
    /// The running turn's tools; set when a turn starts.
    offering: Option<Offering>,
    /// The most background agents that run at once.
    max_agents: NonZeroUsize,
    pause: Arc<dyn Pause>,
    /// The mode that decides from now on; an agent's session starts with
    /// this session's and keeps its own.
    mode: PermissionMode,
    /// Shared with the read workers, which skip what the exclusions name.
    rules: Arc<Rules>,
    rule_files: Option<RuleFiles>,
    /// The files this turn's own writes changed, each with its first change,
    /// which kept what the file held before the turn for undo.
    changed_this_turn: BTreeMap<PathBuf, Op>,
    /// The files this session's writes created, with what its last write
    /// left in each, which allow mode lets a command remove.
    created: HashMap<PathBuf, Written>,
    /// Directories outside the workspace the user allowed reads beneath for
    /// the rest of the session.
    outside_reads: Vec<PathBuf>,
    /// Set while a call waits for its answer, and cleared once the prompt
    /// is answered or left.
    prompt: Option<approval::OpenPrompt>,
    /// What the front-end sends, once [`Session::run`] drives the session;
    /// `None` before, and after the front-end dropped its sender.
    inbox: Option<Receiver<Command>>,
    /// Set by a quit: no further turn starts.
    quitting: bool,
    /// `exec`'s spending limit, shared with the agents; `None` without one.
    limit: Option<Arc<limit::Limit>>,
    /// Set by `/compact`, with its focus: the conversation is compacted once
    /// no turn runs.
    compact_asked: Option<String>,
    /// The mode before `/plan`, while planning.
    planned_from: Option<PermissionMode>,
    /// The goal `/goal` set, while one is.
    goal: Option<goal::Pursuit>,
    hooks: Arc<crate::hooks::Hooks>,
    hook_runner: Option<Arc<dyn crate::hooks::HookRunner>>,
    /// The session's completed turns in a row that called no tool, since
    /// your last message: the no-progress guard a goal and your `Stop` hooks
    /// share.
    idle_turns: u32,
    /// The agent this session runs, as a hook is told; `None` for yours.
    agent_type: Option<String>,

    /// Set by accepting a plan, with whether to clear the context first:
    /// the work starts once no turn runs.
    plan_accepted: Option<bool>,
    /// Stops the read of changes running for `/diff` or `v`, if any.
    reading: Option<CancellationToken>,
    /// The automatic compactions since a request last left enough room.
    compactions_in_a_row: u32,
    /// The background agents running now, in the order they started.
    background: Vec<background::Running>,
    /// The background agents that ended and aren't reported yet.
    ended: Vec<background::Ended>,
    /// The background commands this thread started that run now, in the
    /// order they started.
    commands: Vec<background_command::Running>,
    /// The background commands that ended and aren't recorded yet.
    commands_ended: Vec<background_command::Ended>,
    /// Shared with the background agents.
    lasting: background::SharedLasting,
    /// How many of the lasting answers this session has taken.
    lasting_taken: usize,
    /// The token [`Session::run`] quits on, which cancels the running turn
    /// before the quit is seen between turns.
    quit: Option<CancellationToken>,
    ending: Ending,
}

/// What a turn spent, for its `turn_finished`.
#[derive(Default)]
struct Totals {
    steps: u32,
    usage: Usage,
    cost: Spending,
}

impl Totals {
    fn add(&mut self, usage: Usage, cost: Option<Money>) -> Result<(), SessionError> {
        self.usage = self.usage.saturating_add(usage);
        self.cost = self.cost.checked_add(cost).ok_or(SessionError::Money)?;
        Ok(())
    }
}

impl Session {
    /// Starts a new session on an empty `writer`, recording its header and
    /// mode.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NotFresh`] for a writer that holds records,
    /// [`SessionError::Binding`] when the session model's names are not
    /// identifiers, and [`SessionError::WrongEndpoint`] when the provider is
    /// not the session model's, each with nothing written, and
    /// [`SessionError::Write`] when a record cannot be written.
    pub fn start(writer: Writer, setup: Setup, events: EventSink) -> Result<Self, SessionError> {
        if writer.next_seq() != Seq(1) {
            return Err(SessionError::NotFresh);
        }
        let roles = setup.roles.clone();
        let mut session = Self::new(writer, Vec::new(), setup, Arc::new(Mutex::new(events)))?;
        session.begin()?;
        session.open_roles(&roles)?;
        Ok(session)
    }

    /// Records the header, the link to the call that started a delegated
    /// agent's session, and the mode.
    fn begin(&mut self) -> Result<(), SessionError> {
        self.append(RecordBody::Header(Header {
            schema: SCHEMA,
            workspace: self.workspace.clone(),
            model: self.implementer.binding(),
            openclank: crate::VERSION.to_owned(),
            forked: None,
        }))?;
        if let Some(parent) = self.parent.clone() {
            self.append(RecordBody::ChildOf(parent))?;
        }
        self.append(RecordBody::Mode(ModeSet { mode: self.mode() }))?;
        Ok(())
    }

    /// The mode that decides now.
    const fn mode(&self) -> PermissionMode {
        self.mode
    }

    /// The session on `writer` and its `records`, writing nothing yet.
    fn new(
        writer: Writer,
        records: Vec<Record>,
        setup: Setup,
        events: Arc<Mutex<EventSink>>,
    ) -> Result<Self, SessionError> {
        let model_ref = ModelRef::try_from(&setup.model)?;
        let served = setup.provider.endpoint();
        if *served != model_ref.endpoint {
            return Err(SessionError::WrongEndpoint {
                served: served.clone(),
                bound: model_ref.endpoint,
            });
        }
        let implementer = Active {
            model: model_ref,
            effort: setup.model.effort,
            provider: setup.provider,
            prices: setup.prices,
        };
        Ok(Self {
            redactor: Arc::clone(writer.redactor()),
            writer,
            call: 0,
            workspace: setup.workspace,
            records,
            events,
            active: implementer.clone(),
            implementer,
            roles: RoleModels::default(),
            models: setup.models,
            next: None,
            prefix: setup.system.clone(),
            prefix_measured: None,
            system: setup.system,
            limits: setup.limits,
            tools: registry(
                setup.files.is_some(),
                setup.shell.is_some(),
                !setup.agents.is_empty(),
            ),
            files: setup.files,
            shell: setup.shell,
            fetcher: setup.fetcher,
            mcp: setup.mcp,
            skills: setup.skills,
            agents: setup.agents,
            folders: setup.folders,
            left_out: setup.left_out,
            agent_tools: None,
            parent: None,
            typed: HashMap::new(),
            offering: None,
            outside_reads: Vec::new(),
            pause: setup.pause,
            max_agents: setup.max_agents,
            mode: setup.mode,
            rules: Arc::new(setup.rules),
            rule_files: setup.rule_files,
            changed_this_turn: BTreeMap::new(),
            created: HashMap::new(),
            prompt: None,
            inbox: None,
            quitting: false,
            compact_asked: None,
            limit: None,
            planned_from: None,
            plan_accepted: None,
            goal: None,
            hooks: Arc::clone(&setup.hooks),
            hook_runner: setup.hook_runner.clone(),
            idle_turns: 0,
            agent_type: None,

            reading: None,
            compactions_in_a_row: 0,
            background: Vec::new(),
            ended: Vec::new(),
            commands: Vec::new(),
            commands_ended: Vec::new(),
            lasting: background::SharedLasting::default(),
            lasting_taken: 0,
            quit: None,
            ending: Ending::Interactive,
        })
    }

    /// The session's id.
    #[must_use]
    pub const fn id(&self) -> crate::record::SessionId {
        self.writer.session()
    }

    /// Records input from the user, which the next turn delivers.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Write`] when the record cannot be written.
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
        let input = UserInput {
            text,
            source,
            state,
        };
        // The record holds the command redacted; it runs as typed.
        let typed = input.command().map(str::to_owned);
        let seq = self.append(RecordBody::UserInput(input))?;
        if let Some(command) = typed {
            self.typed.insert(seq, command);
        }
        Ok(seq)
    }

    /// Loads the skill each of `inputs` invokes as `/name`, under the rules
    /// the turn delivering them has just read, and records its text, or why
    /// it was not loaded. A delegated agent's task and a goal judge's
    /// reason invoke none: a model wrote them, and only you invoke a skill.
    fn load_skills(&mut self, inputs: &[Seq]) -> Result<(), SessionError> {
        let texts: Vec<(Seq, String)> = self
            .records
            .iter()
            .filter(|record| inputs.contains(&record.seq))
            .filter_map(|record| match &record.body {
                RecordBody::UserInput(input)
                    if !matches!(
                        input.source,
                        InputSource::Delegate | InputSource::Goal | InputSource::Hook
                    ) =>
                {
                    Some((record.seq, input.text.clone()))
                }
                _ => None,
            })
            .collect();
        for (input, text) in texts {
            match self
                .skills
                .invoked(&text, self.rules.exclusions(), &self.redactor)
            {
                Some(Ok(invoked)) => {
                    self.append(RecordBody::SkillLoaded(SkillLoaded {
                        input,
                        name: invoked.name,
                        path: invoked.path.map(|path| path.display().to_string()),
                        text: invoked.text,
                    }))?;
                }
                Some(Err(problem)) => {
                    self.refuse(
                        Refusal::Skill,
                        &format!(
                            "The skill was not loaded, so the input goes as typed: {problem}."
                        ),
                    )?;
                }
                None => {}
            }
        }
        Ok(())
    }

    /// Sets the turn's prefix to the system prompt with the session's
    /// guidance and then its skills after its first block.
    fn load_guidance(&mut self) {
        self.prefix.clone_from(&self.system);
        let guidance = self
            .files
            .as_ref()
            .map(|files| files.guidance().to_owned())
            .unwrap_or_default();
        let mut at = 1.min(self.prefix.len());
        for text in [guidance, self.skills.listing()] {
            if !text.is_empty() {
                self.prefix.insert(
                    at,
                    SystemBlock {
                        text,
                        cache_boundary: false,
                    },
                );
                at += 1;
            }
        }
    }

    /// The state the session's records describe.
    fn fold(&self) -> Result<Conversation, SessionError> {
        Ok(Conversation::of(&self.records)?)
    }

    /// Writes a record, keeps it for the fold, and emits it.
    fn append(&mut self, body: RecordBody) -> Result<Seq, SessionError> {
        let appended = self.writer.append(body)?;
        Ok(self.keep(appended))
    }

    /// As [`Session::append`], syncing the file before it returns: for the
    /// intent of a command or an edit, which must survive a crash.
    fn append_synced(&mut self, body: RecordBody) -> Result<Seq, SessionError> {
        let appended = self.writer.append_synced(body)?;
        Ok(self.keep(appended))
    }

    fn keep(&mut self, appended: crate::record::Appended) -> Seq {
        let seq = appended.record.seq;
        self.records.push(appended.record.clone());
        self.emit(EventKind::Record(Box::new(appended)));
        seq
    }

    fn emit(&self, kind: EventKind) {
        let event = Event {
            session: self.writer.session(),
            kind,
        };
        // A sink that panicked holds nothing a later event could break.
        (self.events.lock().unwrap_or_else(PoisonError::into_inner))(event);
    }
}

#[cfg(test)]
mod tests;
