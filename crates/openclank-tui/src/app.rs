//! The interface's state and what a key does to it: the transcript, the
//! input and the status line, and the viewport they are drawn in, from top
//! to bottom the live rows, a rule, the input and the status line.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime};

use openclank_core::frontend::{
    Command, Event, EventKind, Submission, WideFolder, sandbox_off, still_outside,
};
use openclank_core::provider::{EndpointId, ModelRef};
use std::collections::{HashMap, VecDeque};

use openclank_core::permissions::{Autonomy, ModeChoice};
use openclank_core::record::{
    ApprovalRequested, Binding, Effort, ForSession, InputSource, Op, PermissionMode, Record,
    RecordBody, Refusal, SessionId, TurnEnd, since_fork,
};
use openclank_core::redact::Redactor;
use openclank_core::tools::command::AutoRuns;
use ratatui::Frame;
use ratatui::buffer::CellWidth;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::command::{
    self, Completion, MODEL_USAGE, ModelCommand, RESUME_USAGE, ResumeCommand, Typed,
};
use crate::input::{Edit, Input};
use crate::menu::{Chose, Menu};
use crate::picker::{Picked, Picker, Typing};
use crate::prompt::{Kind, Prompt};
use crate::remote::{Asking, Remote};
use crate::resume::{Resumable, ResumeList, Sessions};
use crate::row::Row;
use crate::screen::{self, Fitted};
use crate::settings::{Personal, Prompts, Screen, ServersChanged, Setting, UsageShown, Values};
use crate::status::{self, Price, Status};
use crate::theme::{self, Role};
use crate::transcript::{Transcript, counted, note_row, push_counted};

mod agents;
mod attention;
mod background_commands;
mod config;
mod doctor;
mod fork;
mod model;
mod permissions;
mod remote;
mod review;
mod start;
mod tasks;

pub(crate) use background_commands::Task;
use model::Details;
pub use model::ModelDetails;
pub use start::{McpStart, PathEntries, SandboxCheck, SkillMenu, Start};

/// Whether a model takes an effort level.
type Reasons = Box<dyn Fn(&ModelRef) -> bool>;

/// One session's interface.
#[derive(Default)]
pub struct App {
    /// The session's: what the interface makes itself, the input and the
    /// model list, is drawn redacted by it, while what the engine sends
    /// arrives redacted.
    redactor: Arc<Redactor>,
    transcript: Transcript,
    input: Input,
    status: Status,
    /// What `/model` lists.
    models: Vec<ModelRef>,
    /// What `/model`'s list says of a model beside its name.
    model_details: Option<Details>,
    /// This folder's other sessions, which `/resume` lists.
    sessions: Option<Box<dyn Sessions>>,
    /// What `/find` asked to search for, until the screen opens it.
    find: Option<String>,
    /// Whether the terminal's view, then the phone's, has search open.
    searching: [bool; 2],
    fork: fork::Fork,
    /// The sessions of the list `/resume` opened last, by their numbers,
    /// less one, which `/resume` and a number picks from.
    listed: Vec<SessionId>,
    /// What the copy that opened in place of a held session says, until it
    /// says it.
    copied: Option<String>,
    /// What `/config`'s Status tab shows of the files and endpoints, one
    /// line each.
    details: Vec<String>,
    /// What the start, or a switch to auto since, found of the
    /// sandbox, which the Status tab shows.
    sandbox: SandboxCheck,
    /// Which folder wider than a project the session works in, if one.
    wide_folder: Option<WideFolder>,
    /// The MCP servers in your configuration, as the start found them,
    /// which `/mcp` lists.
    mcp: Vec<(String, McpStart)>,
    /// Starts doctor's report, which arrives redacted on the receiver.
    doctor: Option<Box<dyn Fn() -> Receiver<Vec<String>>>>,
    checking: Option<doctor::Checking>,
    /// Your configuration file, which `/config`'s panel reads and saves;
    /// `None` without a configuration directory.
    personal: Option<Box<dyn Personal>>,
    /// The phone remote, which `/remote` turns on; `None` without a
    /// configuration directory.
    remote: Option<Box<dyn Remote>>,
    /// The paired phones `/remote`'s panel lists to forget, in order.
    remote_phones: Vec<String>,
    /// The question whether to pair the phone remote asks about, with that
    /// phone: it shows above anything else open and takes the keys first.
    pairing: Option<(Picker, Asking)>,
    /// How many pairing questions have been asked.
    pairings: u32,
    /// The phone whose pairing the desk last answered, so its question
    /// isn't asked again before remote takes the answer in.
    remote_answered: Option<Asking>,
    /// Where what you send is kept for later sessions in this project.
    prompts: Option<Box<dyn Prompts>>,
    /// The file's settings as the panel last read them.
    values: Values,
    /// Where the terminal draws, which the panel's Screen line switches.
    screen: Screen,
    /// Whether a model takes an effort level; `None` when none does.
    reasoning: Option<Reasons>,
    /// The endpoints the configuration gained since the session started.
    added: Option<Box<dyn Fn() -> Vec<EndpointId>>>,
    /// The session the program opens once this one has ended: the one
    /// `/resume` picked, or a new one `/clear` asked for.
    next: Option<Next>,
    /// The tool approval the keys answer while open.
    prompt: Option<Prompt>,
    /// The approvals asked and not yet opened, oldest first.
    waiting: VecDeque<Prompt>,
    /// When the input box or a list's filter last took what you typed or
    /// pasted.
    typed: Option<Instant>,
    /// Answers to waiting requests that "don't ask again" settled, sent
    /// after its own.
    settled: Vec<Command>,
    /// The list `/model`, `/resume`, `/config` or a proposed plan opened,
    /// while no approval is open; one opened in its place replaces it.
    picker: Option<Open>,
    /// How many confirmations a list has asked, `/undo`'s or the offer to
    /// accept a plan, so each is a new question.
    confirmations: u32,
    asked: permissions::Asked,
    /// Whether `/plan` asked for a plan that is not yet accepted, so each
    /// turn that completes offers to accept it.
    planning: bool,
    /// Whether the session holds anything the user sent, resumed or live.
    sent: bool,
    /// The agents the session delegated to, by their sessions.
    agents: HashMap<SessionId, agents::Agent>,
    /// The background agents and commands, in the order they started.
    background: Vec<Task>,
    /// The background commands that started, by session and call.
    commands: HashMap<(SessionId, Op), background_commands::BackgroundCommand>,
    /// The background agent whose thread, or the command whose output, the
    /// live area shows, read-only.
    viewing: Option<Task>,
    /// `/tasks`, while it's open; an approval or another list open shows
    /// in its place and takes the keys.
    tasks: Option<tasks::Tasks>,
    /// What a second press of the last key does: Esc on a draft clears
    /// it, and Ctrl+C on an empty input exits. An Esc that stopped a turn
    /// doesn't count.
    again: Option<Again>,
    /// The tab title's folder and the bell.
    attention: attention::Attention,
    /// The `/` menu, open while a command's name is typed.
    menu: Menu,
    /// Finds the skills the menu lists.
    skill_menu: Option<SkillMenu>,
    /// Finds what Tab completes an `@path` with.
    path_entries: Option<PathEntries>,
    /// Keeps keys from answering a prompt until the terminal has shown its display and drained input typed before it; only the terminal clears it.
    answers_blocked: bool,
    /// The offer to accept a plan that [`Self::close_offer`] closed since
    /// the terminal last looked, by its number among the confirmations.
    offer_closed: Option<u32>,
    /// Where what the interface takes in now was typed.
    keyboard: Keyboard,
}

/// Where a key or a line was typed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Keyboard {
    #[default]
    Desk,
    Phone,
}

/// The session the program opens once this one has ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// The session of this folder `/resume` picked.
    Resume(SessionId),
    /// The fork `/fork` wrote, which opens as a resume of it.
    Fork {
        /// Written by the engine before this session ended.
        fork: SessionId,
        /// What waits in its input, unsent; none for a fork from here.
        draft: Option<String>,
        /// The directories outside the workspace you allowed reads beneath,
        /// which the fork keeps.
        reads: Vec<PathBuf>,
    },
    /// A new conversation, as `/clear` asks, leaving this one to `/resume`.
    New,
    /// This session again, once setup has asked its questions at the
    /// terminal, as `/setup` asks.
    Setup,
    /// This session again, with its MCP servers as `/mcp` changed them.
    Reopen(ServersChanged),
}

/// What `/setup` says when the phone sends it.
const SETUP_FROM_PHONE: &str = "/setup asks for a key at the computer's terminal; run it there.";

/// What a second press of the same key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Again {
    ClearDraft,
    Exit,
}

/// The status line's place after Ctrl+C on an empty input.
const EXIT_AGAIN: &str = "Press Ctrl+C again to exit";

/// What a fork says where its copy ends.
const FORKED: &str = "Forked here: the conversation before this is a copy. No file was changed, and the original session keeps its cost, /undo, agents and background commands.";

/// A question the keys answer, which the terminal shows, and drains the
/// input typed before it, before keys may answer it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Question {
    /// The approval prompt of this operation, in the session of the agent
    /// that asks, if one does.
    Prompt(Option<SessionId>, Op),
    /// A confirmation a list asks, `/undo`'s or the offer to accept a
    /// plan, counted from 1.
    Confirmation(u32),
    /// Whether to pair a phone, counted from 1 apart from the others, so
    /// a question it covered is a new one once it closes.
    Pairing(u32),
}

/// The list open, which takes the keys.
#[expect(
    clippy::large_enum_variant,
    reason = "the app holds one list at a time, never a collection of them"
)]
enum Open {
    Picker(Picker, Picking),
    Resume(ResumeList),
    Changes(review::Changes),
}

/// Which command's list is open.
#[derive(Clone, Copy)]
enum Picking {
    Model,
    /// The confirmation about this turn.
    Undo(u32),
    /// The offer to accept the plan.
    Plan,
    /// `/config`'s Config tab.
    Settings,
    /// `/effort`'s levels: the model's default, then lowest first.
    Effort,
    /// `/theme`'s themes.
    Theme,
    /// `/config`'s Status tab.
    Status,
    /// `/mcp`'s list of servers.
    Mcp,
    /// `/remote`'s panel.
    Remote,
    /// `/permissions`' Modes tab.
    Modes,
    /// Whether to take over the session another terminal holds.
    TakeOver(SessionId),
    /// `/permissions`' autonomy switches, each with whether it's on.
    Autonomy([(Autonomy, bool); 3]),
    /// `/permissions`' panel where no switch can be kept.
    Permissions,
    /// The choices for one of the panel's settings.
    Setting(Setting),
    /// `/fork`'s points: from here, then your messages, newest first.
    Fork,
}

impl Open {
    /// Whether typing narrows the list.
    fn filters(&self) -> bool {
        match self {
            Self::Picker(picker, _) => picker.filter().is_some(),
            Self::Resume(_) => true,
            Self::Changes(_) => false,
        }
    }

    /// Whether typing closes the list and goes into the input, as for a
    /// list that takes only the arrows, Enter and Esc; one that filters by
    /// typing, an open file, and a question stay open.
    fn yields_to_typing(&self) -> bool {
        match self {
            Self::Picker(picker, picking) => match picking {
                Picking::Settings
                | Picking::Effort
                | Picking::Theme
                | Picking::Status
                | Picking::Mcp
                | Picking::Remote
                | Picking::Modes
                | Picking::Autonomy(_)
                | Picking::Permissions => true,
                // A model line's choices filter.
                Picking::Setting(_) => picker.filter().is_none(),
                Picking::Model
                | Picking::Fork
                | Picking::Undo(_)
                | Picking::Plan
                | Picking::TakeOver(_) => false,
            },
            Self::Resume(_) => false,
            Self::Changes(view) => !view.is_open(),
        }
    }
}

/// What drawing the viewport tells the fullscreen view.
pub(crate) struct Drawn {
    /// Whether the question open, if any, was drawn whole.
    pub(crate) question_shown: bool,
    /// The draft's rows, without their prompt and hang.
    pub(crate) draft: Vec<Fitted>,
    pub(crate) draft_area: Rect,
}

/// The viewport's contents at one width, before they are fitted to its
/// height.
struct View {
    live: Vec<Line<'static>>,
    /// Where among `live` the open question's rows begin, unless answers
    /// wait and a placeholder stands in for them.
    question: Option<usize>,
    /// Where among `live` the selection of the list open begins.
    selected: Option<usize>,
    input: Vec<Fitted>,
    /// Where the cursor sits among the input's lines, if anywhere.
    cursor: Option<Position>,
    status: Line<'static>,
}

/// What a prompt for `requested` is about: a command, a fetch or a
/// server's tool as the call's tool says, and otherwise what a "yes for this
/// session" would allow.
fn kind(requested: &ApprovalRequested, command: bool, fetch: bool, mcp: bool) -> Kind {
    match &requested.for_session {
        _ if mcp => Kind::Tool {
            rule: requested.always.first().cloned(),
        },
        _ if command => Kind::Command {
            always: requested.always.clone(),
            outside_sandbox: requested.outside_sandbox,
        },
        _ if fetch => Kind::Fetch {
            host: requested.always.first().cloned(),
        },
        Some(ForSession::Edits) => Kind::Edit,
        Some(ForSession::Reads { .. }) => Kind::Outside { read: true },
        None => Kind::Outside { read: false },
    }
}

/// What resuming a session another terminal holds offers, yes first.
const TAKE_OVER_CHOICES: [&str; 2] = ["Yes, take it over", "No, stay here"];

/// What `/undo`'s confirmation offers, yes first.
const UNDO_CHOICES: [&str; 2] = ["Yes, undo", "No, cancel"];

/// The rule and the status line.
const FIXED_ROWS: usize = 2;

/// The most rows the scrollback is written again with after a resize.
const REWRITTEN_ROWS: usize = 10_000;

/// Written after the rows when older ones were left out.
const NOT_REWRITTEN: &str =
    "Earlier conversation isn't redrawn after a resize; openclank --continue shows it all.";

impl App {
    /// The interface of a session whose keys `redactor` holds.
    #[must_use]
    pub fn new(redactor: Arc<Redactor>) -> Self {
        Self {
            redactor,
            ..Self::default()
        }
    }

    /// The interface whose `/model` list shows beside each model what
    /// `details` gives, where the width allows.
    #[must_use]
    pub fn with_model_details(
        mut self,
        details: impl Fn(&ModelRef) -> Option<ModelDetails> + 'static,
    ) -> Self {
        self.model_details = Some(Box::new(details));
        self
    }

    /// The interface naming, as `/model` opens, the endpoints
    /// `added` says the configuration gained since the session started.
    #[must_use]
    pub fn with_added_endpoints(mut self, added: impl Fn() -> Vec<EndpointId> + 'static) -> Self {
        self.added = Some(Box::new(added));
        self
    }

    /// The interface with `models` listed as what `/model` can switch to.
    #[must_use]
    pub fn with_models(mut self, models: Vec<ModelRef>) -> Self {
        self.models = models;
        self
    }

    /// The interface whose `/config` panel reads and saves `personal`.
    #[must_use]
    pub fn with_personal(mut self, personal: Box<dyn Personal>) -> Self {
        self.personal = Some(personal);
        self
    }

    /// The interface keeping what you send in `prompts`, with Up and Ctrl+R
    /// reaching `earlier`, what you sent in this project before, oldest
    /// first, after any history a resumed session gave it.
    #[must_use]
    pub fn with_prompts(mut self, prompts: Box<dyn Prompts>, earlier: Vec<String>) -> Self {
        for text in earlier {
            self.input.remember(text);
        }
        self.prompts = Some(prompts);
        self
    }

    /// The interface offering effort levels for the models `reasoning`
    /// says take one.
    #[must_use]
    pub fn with_reasoning(mut self, reasoning: impl Fn(&ModelRef) -> bool + 'static) -> Self {
        self.reasoning = Some(Box::new(reasoning));
        self
    }

    /// The status line naming each model by what `names` gives, its short
    /// name such as `Haiku 5.5`, or by its id where that's `None`.
    #[must_use]
    pub fn with_model_names(
        mut self,
        names: impl Fn(&ModelRef) -> Option<String> + 'static,
    ) -> Self {
        self.status.names = Some(Box::new(names));
        self
    }

    /// The interface for models whose cost `prices` says: the status line
    /// leaves the cost out for one on this computer, and says "price
    /// unknown" from the start for one without a price.
    #[must_use]
    pub fn with_model_prices(mut self, prices: impl Fn(&ModelRef) -> Price + 'static) -> Self {
        self.status.prices = Some(Box::new(prices));
        self
    }

    /// The interface whose status line shows what `usage` says of the
    /// session's use.
    #[must_use]
    pub const fn with_usage(mut self, usage: UsageShown) -> Self {
        self.status.usage = usage;
        self
    }

    /// The interface drawn on `screen`.
    #[must_use]
    pub const fn with_screen(mut self, screen: Screen) -> Self {
        self.screen = screen;
        self
    }

    /// The interface showing as much as `view` does.
    #[must_use]
    pub fn with_view(mut self, view: openclank_core::frontend::View) -> Self {
        self.transcript = Transcript::new(view);
        self
    }

    /// The interface for a session whose auto runs commands as `auto` says
    /// at its start.
    #[must_use]
    pub const fn with_auto(mut self, auto: AutoRuns) -> Self {
        self.status.auto = auto;
        self
    }

    /// Sets whether Shift+Tab reaches auto without the sandbox.
    #[must_use]
    pub const fn with_unsandboxed_key(mut self, on: bool) -> Self {
        self.status.unsandboxed_key = on;
        self
    }

    /// The interface for a workspace in the Git working tree at `git_root`,
    /// whose branch the status line shows.
    #[must_use]
    pub fn with_git_root(mut self, git_root: Option<PathBuf>) -> Self {
        self.status.git_root = git_root;
        self.status.read_branch();
        self
    }

    /// The interface with `details` as what `/config`'s Status tab shows of
    /// the files and endpoints.
    #[must_use]
    pub fn with_details(mut self, details: Vec<String>) -> Self {
        self.details = details;
        self
    }

    /// The interface with `sessions` as what `/resume` can switch to.
    #[must_use]
    pub fn with_sessions(mut self, sessions: Box<dyn Sessions>) -> Self {
        self.sessions = Some(sessions);
        self
    }

    /// The session the program opens next, once this one has ended.
    #[must_use]
    pub const fn next(&self) -> Option<&Next> {
        self.next.as_ref()
    }

    /// The session the program opens next, once this interface is done.
    #[must_use]
    pub fn into_next(self) -> Option<Next> {
        self.next
    }

    /// The phone remote, which the session opened next keeps.
    pub fn take_remote(&mut self) -> Option<Box<dyn Remote>> {
        self.remote.take()
    }

    /// Shows `line` as the interface's own note.
    pub fn notice(&mut self, line: &str) {
        self.transcript.notice(&[line]);
    }

    /// Does `act`, taking in what the phone sent, as typed on the phone.
    pub(crate) fn on_phone<T>(&mut self, act: impl FnOnce(&mut Self) -> T) -> T {
        self.keyboard = Keyboard::Phone;
        let done = act(self);
        self.keyboard = Keyboard::Desk;
        done
    }

    /// Whether a turn, an agent or a background command runs, or a message
    /// waits to be sent, which `command` waits for, saying so.
    fn busy(&mut self, command: &str) -> bool {
        let busy = self.working()
            || self.agents_running() > 0
            || self.commands_running() > 0
            || self.transcript.holds_input();
        if busy {
            self.transcript.notice(&[format!(
                "Wait until no turn, agent or background command runs and no message waits to be sent, or stop them, then {command} again."
            )]);
        }
        busy
    }

    /// `/setup`: ends this session for setup's questions at the terminal,
    /// unless the phone sent it or something runs.
    fn setup_command(&mut self) -> Option<Command> {
        if self.keyboard == Keyboard::Phone {
            self.transcript.notice(&[SETUP_FROM_PHONE]);
            return None;
        }
        if self.busy("/setup") {
            return None;
        }
        self.next = Some(Next::Setup);
        Some(Command::Quit)
    }

    /// Whether another terminal asked for the session since it opened,
    /// while nothing else is to open next.
    pub(crate) fn claimed(&self) -> bool {
        self.next.is_none()
            && self
                .sessions
                .as_ref()
                .is_some_and(|sessions| sessions.claimed())
    }

    /// Whether the user sent anything in the session, which `--continue`
    /// passes over otherwise.
    #[must_use]
    pub const fn sent(&self) -> bool {
        self.sent
    }

    /// The session's mode, once its records name it.
    #[must_use]
    pub const fn mode(&self) -> Option<ModeChoice> {
        self.status.mode()
    }

    /// Whether Shift+Tab reaches auto without the sandbox, which the session
    /// opened next keeps.
    #[must_use]
    pub const fn unsandboxed_key(&self) -> bool {
        self.status.unsandboxed_key
    }

    /// The session model in force, as `endpoint/model`, and its effort.
    #[must_use]
    pub fn model(&self) -> Option<(String, Option<Effort>)> {
        Some((self.status.model()?.to_owned(), self.status.effort()))
    }

    /// Shows the records a resumed session already held, as the transcript
    /// and the status line saw them then; no prompt among them opens again.
    pub fn history(&mut self, records: &[Record]) {
        // A fork's records before its point are its conversation only: what
        // ran and was spent then stays with the original.
        let (copied, own) = records.split_at(records.len() - since_fork(records).len());
        for record in copied {
            self.earlier_input(record);
            self.transcript.set_price(self.status.session_price());
            self.transcript.history(record);
            if !matches!(record.body, RecordBody::RequestOutcome(_)) {
                self.status.record(&record.body);
            }
        }
        if !copied.is_empty() {
            let notice = self.copied.take();
            self.transcript
                .notice(&[notice.as_deref().unwrap_or(FORKED)]);
        }
        for record in own {
            self.command_record(record.session, record, None);
            if self.agents.contains_key(&record.session) {
                self.agent_record(record.session, record);
                continue;
            }
            self.earlier_input(record);
            self.sent |= matches!(record.body, RecordBody::UserInput(_));
            match &record.body {
                RecordBody::Delegated(delegated) => {
                    self.delegated(delegated, record.millis(), None);
                }
                RecordBody::AgentReport(report) => self.reported(report, record.millis()),
                _ => {}
            }
            self.transcript.set_price(self.status.session_price());
            self.transcript
                .set_agents_working(self.agents_running() > 0);
            self.transcript.history(record);
            self.status.record(&record.body);
        }
        self.commands_interrupted();
    }

    /// Takes in what you sent before the session was opened: Up and Ctrl+R
    /// reach it, and `/fork` can go back to it.
    fn earlier_input(&mut self, record: &Record) {
        self.fork.note(record);
        if let RecordBody::UserInput(input) = &record.body
            && input.source == InputSource::Tui
            && !command::written_for_you(&input.text)
        {
            self.input.remember(input.text.clone());
        }
    }

    /// Takes in one event from the engine.
    pub fn apply(&mut self, event: &Event) {
        self.apply_at(event, Instant::now());
    }

    /// Takes in one event from the engine as it arrives at `now`, when what
    /// it starts or ends is timed from, and makes the bell due when it
    /// should ring.
    pub(crate) fn apply_at(&mut self, event: &Event, now: Instant) {
        let before = self.watched();
        self.take_in(event, now);
        self.open_waiting(now);
        self.ring_since(before);
    }

    /// Takes in one event from the engine as it arrives at `now`.
    fn take_in(&mut self, event: &Event, now: Instant) {
        if self.command_output(event) {
            return;
        }
        let now = Some(now);
        if let EventKind::Record(appended) = &event.kind {
            self.command_record(event.session, &appended.record, now);
        }
        if self.agent_event(event) {
            return;
        }
        self.transcript.set_price(self.status.session_price());
        self.transcript
            .set_agents_working(self.agents_running() > 0);
        self.transcript.apply(event);
        let previous_mode = self.status.mode();
        self.status.apply(event);
        if let EventKind::Permissions(permissions) = &event.kind {
            self.open_permissions(permissions);
        }
        if let EventKind::Forked { fork, reads } = &event.kind {
            self.next = Some(Next::Fork {
                fork: *fork,
                draft: self.fork.take_draft(),
                reads: reads.clone(),
            });
        }
        if let EventKind::Changes { request, read } = &event.kind
            && let Some(Open::Changes(view)) = &mut self.picker
            && let Err(said) = view.arrived(*request, read)
        {
            self.picker = None;
            self.transcript.notice(&[said]);
        }
        if let EventKind::UndoAsks { turn, .. } = &event.kind {
            let choices = UNDO_CHOICES.map(str::to_owned).to_vec();
            self.confirmations += 1;
            self.picker = Picker::new("Undo it?", choices, 0)
                .map(|picker| Open::Picker(picker, Picking::Undo(*turn)));
        }
        if let EventKind::Record(appended) = &event.kind {
            self.rules_record(None, &appended.record.body);
            match &appended.record.body {
                // Live only: a session resumed again does not give it back
                // twice.
                RecordBody::InputReturned(returned) => self.input.prepend(&returned.text),
                RecordBody::UserInput(_) => {
                    self.sent = true;
                    self.fork.note(&appended.record);
                }
                RecordBody::Goal(_) => self.fork.note(&appended.record),
                RecordBody::Delegated(delegated) => {
                    self.delegated(delegated, appended.record.millis(), now);
                }
                RecordBody::ApprovalRequested(requested) => {
                    let op = requested.op;
                    let kind = kind(
                        requested,
                        self.transcript.command_prompt(op),
                        self.transcript.fetch_prompt(op),
                        self.transcript.mcp_prompt(op),
                    );
                    self.waiting.push_back(
                        Prompt::new(op, kind)
                            .for_call(requested.call)
                            .showing(&requested.display)
                            .because(&requested.reason),
                    );
                }
                RecordBody::ApprovalAnswered(answered) => {
                    self.close_prompt(None, Some(answered.op));
                }
                RecordBody::AgentReport(report) => {
                    self.reported(report, appended.record.millis());
                }
                RecordBody::TurnFinished(finished) => {
                    self.close_prompt(None, None);
                    if self.planning && finished.reason == TurnEnd::Completed {
                        let choices = command::PLAN_CHOICES.map(str::to_owned).to_vec();
                        self.confirmations += 1;
                        self.picker = Picker::new("Accept the plan?", choices, 0)
                            .map(|picker| Open::Picker(picker, Picking::Plan));
                    }
                }
                RecordBody::Mode(_) => self.mode_set(previous_mode),
                // A refused switch to auto leaves auto out of the panel
                // and Shift+Tab until a switch to it is taken.
                RecordBody::Error(error) if error.is(Refusal::Mode) => {
                    self.asked.mode_refused();
                    self.sandbox = SandboxCheck::Unavailable(error.message.clone());
                }
                _ => {}
            }
        }
    }

    /// Takes in the mode just recorded live after `before`: a change other
    /// than Shift+Tab's leaves one line naming it, and a switch to a
    /// sandboxed auto adds the sandbox's check, since the switch ran it.
    /// Auto mode without the sandbox warns each time it's recorded. Leaving
    /// it for sandboxed auto shows the check for Shift+Tab too, and leaving
    /// it for any mode then says what still runs outside.
    fn mode_set(&mut self, before: Option<ModeChoice>) {
        let Some(choice) = self.status.mode() else {
            return;
        };
        let mode = choice.mode();
        // Switching the mode leaves planning.
        if mode != PermissionMode::Read {
            self.planning = false;
            self.close_offer();
        }
        // The status line shows a mode Shift+Tab switched to.
        let cycled = self.asked.mode_cycled(choice);
        let switched = before.is_some_and(|before| before != choice);
        let checked = switched && choice == ModeChoice::Mode(PermissionMode::Auto);
        if checked {
            self.sandbox = SandboxCheck::Ready;
        }
        let mut rows = Vec::new();
        // From auto in the sandbox, the warning alone says what changed.
        let named = checked || before.is_some_and(|before| before.mode() != mode);
        if !cycled && named {
            rows.push(note_row(&format!("Mode: {}", status::mode_name(mode))));
        }
        let was_unsandboxed = before == Some(ModeChoice::AutoWithoutSandbox);
        if checked && (!cycled || was_unsandboxed) {
            rows.push(sandbox_ready_row());
        }
        if choice == ModeChoice::AutoWithoutSandbox {
            rows.push(note_row(sandbox_off(self.wide_folder)));
        } else if was_unsandboxed
            && (self.agents_running() + self.commands_running() > 0
                || self.transcript.command_outside())
        {
            rows.push(note_row(still_outside(self.wide_folder)));
        }
        if !rows.is_empty() {
            self.transcript.show(rows);
        }
    }

    /// Whether a turn is running, which decides what Esc and Ctrl+C do.
    #[must_use]
    pub const fn working(&self) -> bool {
        self.status.working()
    }

    /// Whether an approval, a list, a thread, the `/` menu or a search is
    /// open, which Esc closes before the fullscreen view jumps or a turn
    /// stops.
    pub(crate) fn overlay_open(&self) -> bool {
        self.pairing.is_some()
            || self.prompt.is_some()
            || self.picker.is_some()
            || self.tasks.is_some()
            || self.viewing.is_some()
            || self.input.searching()
            || self.menu_typed().is_some()
    }

    /// The operation whose prompt the answer keys belong to, if any.
    pub(crate) fn answer_context(&self) -> Option<Op> {
        self.prompt.as_ref().map(Prompt::op)
    }

    /// The question the keys answer now, if any.
    pub(crate) fn question(&self) -> Option<Question> {
        if self.pairing.is_some() {
            return Some(Question::Pairing(self.pairings));
        }
        match (&self.prompt, &self.picker) {
            (Some(prompt), _) => Some(Question::Prompt(prompt.agent_session(), prompt.op())),
            (
                None,
                Some(Open::Picker(_, Picking::Undo(_) | Picking::Plan | Picking::TakeOver(_))),
            ) => Some(Question::Confirmation(self.confirmations)),
            (None, _) => None,
        }
    }

    /// Whether what you type goes into the input: under the offer to accept
    /// a plan, or where nothing open keeps its keys.
    fn typing_reaches_input(&self) -> bool {
        self.offer_open()
            || (self.pairing.is_none()
                && self.prompt.is_none()
                && self.tasks.is_none()
                && self.viewing.is_none()
                && self.picker.as_ref().is_none_or(Open::yields_to_typing))
    }

    /// Whether the offer to accept a plan is the question open.
    const fn offer_open(&self) -> bool {
        self.pairing.is_none()
            && self.prompt.is_none()
            && matches!(&self.picker, Some(Open::Picker(_, Picking::Plan)))
    }

    /// Whether `code` is a `/` over a list with nothing in its filter,
    /// which opens the `/` menu as it does over the lists typing closes.
    fn slash_opens_menu(&self, code: KeyCode) -> bool {
        code == KeyCode::Char('/')
            && self.tasks.is_none()
            && self.viewing.is_none()
            && matches!(&self.picker, Some(Open::Picker(picker, _)) if picker.filter() == Some(""))
    }

    /// Whether collapsed output is shown whole, as Ctrl+O switches it.
    pub(crate) const fn expanded(&self) -> bool {
        self.transcript.expanded()
    }

    /// What `/find` asked to search for, taken by the screen that opens it.
    pub(crate) const fn take_find(&mut self) -> Option<String> {
        self.find.take()
    }

    /// Whether a list or the `/` menu is open, whose keys search would take.
    pub(crate) fn lists_open(&self) -> bool {
        self.picker.is_some() || self.tasks.is_some() || self.menu_typed().is_some()
    }

    /// Notes whether the phone's view, or the terminal's, has search open
    /// now, as each says before it draws: while either has, long output
    /// shows whole, so matches inside it can be found and seen.
    pub(crate) fn searching(&mut self, phone: bool, open: bool) {
        let was = self.searching.contains(&true);
        self.searching[usize::from(phone)] = open;
        let now = self.searching.contains(&true);
        if now != was {
            self.show_whole(now, None);
        }
    }

    /// Keeps long output whole, after search, in the thread open when
    /// `in_thread`, or in the conversation: Enter closed it there.
    pub(crate) fn keep_whole(&mut self, in_thread: bool) {
        self.show_whole(self.searching.contains(&true), Some(in_thread));
    }

    /// Asks the screen to open search for `words`; scrollback has the
    /// terminal's own.
    fn find_asked(&mut self, words: String) -> Option<Command> {
        if self.screen == Screen::Scrollback {
            self.transcript
                .notice(&["In scrollback, find with your terminal's own search."]);
        } else {
            self.find = Some(words);
        }
        None
    }

    /// Keeps new answer choices unavailable while the terminal drains pre-display input.
    pub(crate) const fn block_answers(&mut self, blocked: bool) {
        self.answers_blocked = blocked;
    }

    /// Whether keys are still kept from answering this display's prompt.
    pub(crate) const fn answers_blocked(&self) -> bool {
        self.answers_blocked
    }

    /// Applies one key, and returns the command it sends, if any. Esc stops
    /// the running turn; Ctrl+C stops it, or else clears the input, or else
    /// quits on a second press; Ctrl+D quits when the input is empty. A submitted line is
    /// input for the model, except `/model`, `/permissions` and `/resume`.
    pub fn key(&mut self, key: KeyEvent) -> Option<Command> {
        self.key_answering(key, self.answers_blocked, Instant::now())
    }

    /// As [`App::key`], of a key typed at `now` on a surface whose keys are
    /// kept from answering the question open now when `blocked`, as they
    /// are until the question was on its screen.
    pub(crate) fn key_answering(
        &mut self,
        key: KeyEvent,
        blocked: bool,
        now: Instant,
    ) -> Option<Command> {
        let again = self.again.take();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let interrupt = ctrl && matches!(key.code, KeyCode::Char('c' | 'd'));
        // A question that opened over /tasks leaves the list's Esc to it:
        // it closes the list, and the question waits for its own answer.
        if key.code == KeyCode::Esc
            && self.pairing.is_none()
            && self.prompt.is_some()
            && self.tasks.take().is_some()
        {
            return None;
        }
        if blocked && !interrupt && !self.draft_answers_offer() {
            let safe = match key.code {
                KeyCode::Esc => true,
                KeyCode::Char('n' | 'N') => self.answer_context().is_some(),
                _ => false,
            };
            if !safe {
                return None;
            }
        }
        if !ctrl && self.pairing_key(key.code) {
            return None;
        }
        if let Some(asker) = self.prompt.as_ref().and_then(Prompt::agent_session)
            && key.code == KeyCode::Char('o')
            && !ctrl
        {
            self.open_thread(asker);
            return None;
        }
        if let Some(prompt) = &mut self.prompt
            && !ctrl
        {
            // One answer per prompt; the engine's record closes it.
            let answer = prompt.key(key);
            if matches!(answer, Some(Command::AnswerAlways { .. })) {
                if let Some(said) = prompt.added() {
                    self.asked
                        .saving_rules(prompt.agent_session(), prompt.op(), said);
                }
                self.settle_waiting();
            }
            if answer.is_some() {
                self.prompt = None;
                self.open_waiting(now);
            }
            return answer;
        }
        if self.tasks.is_some() && self.picker.is_none() && !ctrl {
            return self.tasks_key(key.code);
        }
        // A thread is read-only: Esc returns, and Ctrl+C stops its agent or
        // command.
        if let Some(task) = self.viewing()
            && self.picker.is_none()
        {
            return match key.code {
                KeyCode::Esc => {
                    self.viewing = None;
                    None
                }
                KeyCode::Char('c') if ctrl => Some(task.stop()),
                KeyCode::Char('o') if ctrl => {
                    self.toggle_thread_expanded();
                    None
                }
                _ => None,
            };
        }
        // The key goes on to the input once the list it closes is gone.
        if self.types_over(key) {
            self.picker = None;
        }
        let to_input = ctrl || self.offer_yields(key.code);
        if let Some(Open::Picker(_, tab)) = &self.picker
            && !to_input
            && matches!(
                key.code,
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right
            )
        {
            return self.tab_key(*tab, key.code, now);
        }
        if self.picker.is_some() && !to_input {
            return self.picker_key(key.code, now);
        }
        if Menu::takes(key.code) && key.modifiers.is_empty() && self.menu_typed().is_some() {
            self.typed = Some(now);
            // The offer hid the menu, whose keys need it on the screen.
            self.close_offer();
            let chose = self.menu.key(key.code, self.input.text().0);
            return self.menu_chose(chose);
        }
        if key.code == KeyCode::Tab {
            self.typed = Some(now);
            self.complete();
            return None;
        }
        // Esc drops doctor's report on its way before it stops a turn.
        if key.code == KeyCode::Esc && self.checking.take().is_some() {
            return None;
        }
        self.prompt_key(key, ctrl, again, now)
    }

    /// What Tab, Shift+Tab, Left or Right, as `code`, does to `list`: goes to
    /// its other tab, saves `/model`'s choice as the default, or does what
    /// any key does to a list without tabs.
    fn tab_key(&mut self, list: Picking, code: KeyCode, now: Instant) -> Option<Command> {
        match list {
            Picking::Settings => self.open_status(),
            Picking::Status => self.open_panel(Setting::Model),
            // The Rules tab shows what the engine reads.
            Picking::Modes => return Some(Command::ShowPermissions),
            Picking::Autonomy(_) | Picking::Permissions => self.open_modes(),
            Picking::Model if code == KeyCode::Tab => return self.pick_default(),
            Picking::Model
            | Picking::Undo(_)
            | Picking::Plan
            | Picking::Effort
            | Picking::Theme
            | Picking::Mcp
            | Picking::Remote
            | Picking::TakeOver(_)
            | Picking::Setting(_)
            | Picking::Fork => return self.picker_key(code, now),
        }
        None
    }

    /// What `key`, typed at `now`, does at the prompt, with no picker or
    /// panel open.
    fn prompt_key(
        &mut self,
        key: KeyEvent,
        ctrl: bool,
        again: Option<Again>,
        now: Instant,
    ) -> Option<Command> {
        if self.input.searching() {
            self.typed = Some(now);
            self.input.key(key);
            return None;
        }
        match key.code {
            KeyCode::Esc if self.working() => Some(Command::Cancel),
            // Twice on a draft, with no turn running, clears it into the
            // history.
            KeyCode::Esc if !self.input.is_empty() => {
                if again == Some(Again::ClearDraft) {
                    self.input.clear_into_history();
                } else {
                    self.again = Some(Again::ClearDraft);
                }
                None
            }
            KeyCode::Up
                if key.modifiers.is_empty()
                    && self.input.on_first_line()
                    && self.transcript.holds_input() =>
            {
                self.typed = Some(now);
                Some(Command::TakeBack)
            }
            KeyCode::Char('c') if ctrl => {
                if self.working() {
                    Some(Command::Cancel)
                } else if !self.input.is_empty() {
                    self.input.clear_into_history();
                    None
                } else if again == Some(Again::Exit) {
                    Some(Command::Quit)
                } else {
                    self.again = Some(Again::Exit);
                    None
                }
            }
            KeyCode::Char('d') if ctrl && self.input.is_empty() => Some(Command::Quit),
            KeyCode::Char('t') if ctrl => {
                // A question takes the list's place, so it would open unseen.
                if self.question().is_none() {
                    self.open_tasks();
                }
                None
            }
            KeyCode::Char('o') if ctrl => {
                self.transcript.toggle_expanded();
                None
            }
            KeyCode::BackTab => {
                let next = cycled(
                    self.status.mode()?,
                    !self.auto_unavailable(),
                    self.status.unsandboxed_key,
                );
                self.asked.cycle(next);
                Some(permissions::switch_to(next))
            }
            // As the idle status line's hint says.
            KeyCode::Char('?') if !ctrl && self.input.is_empty() => {
                self.transcript.notice(&command::help());
                None
            }
            _ => self.input_key(key, now),
        }
    }

    /// What `key`, typed at `now`, does in the input box.
    fn input_key(&mut self, key: KeyEvent, now: Instant) -> Option<Command> {
        let edit = self.input.key(key);
        if edit != Edit::Ignored {
            self.typed = Some(now);
        }
        match edit {
            Edit::Submitted(text) => return self.submitted(text),
            // A line Up or Down recalls doesn't open the menu, so they
            // keep walking the history; the next edit to it does.
            Edit::Edited if matches!(key.code, KeyCode::Up | KeyCode::Down) => self.menu.close(),
            Edit::Edited => {
                if self.input.text().0 == "/" {
                    self.find_skills();
                }
                self.refresh_menu();
            }
            Edit::Ignored => {}
        }
        None
    }

    /// Brings the `/` menu up to date with the input just changed; opening,
    /// it takes the place of the offer to accept a plan.
    fn refresh_menu(&mut self) {
        self.menu.edited(self.input.text().0);
        if self.menu_typed().is_some() {
            self.close_offer();
        }
    }

    /// What's typed, when the `/` menu shows over it.
    fn menu_typed(&self) -> Option<&str> {
        let (typed, _) = self.input.text();
        (!self.input.searching() && self.menu.is_open(typed)).then_some(typed)
    }

    /// What the menu's `chose` does: fills the input, or sends the line as
    /// Enter sends it, into the history.
    fn menu_chose(&mut self, chose: Chose) -> Option<Command> {
        match chose {
            Chose::Nothing => None,
            Chose::Fill(line) => {
                self.input.replace(line);
                None
            }
            Chose::Send(line) => {
                self.input.replace(line.clone());
                self.input.clear_into_history();
                self.submitted(line)
            }
        }
    }

    /// What picking the item at `index` of a `picking` list does.
    fn picked(&mut self, picking: Picking, index: usize) -> Option<Command> {
        match picking {
            Picking::Model => self.offered().get(index).map(|model| {
                Command::SetModel(Binding {
                    endpoint: model.endpoint.clone().into(),
                    model: model.model.clone().into(),
                    effort: None,
                })
            }),
            Picking::Undo(turn) => (index == 0).then_some(Command::Undo {
                confirmed: Some(turn),
            }),
            // Keeping on planning sends nothing: what is typed next goes to
            // the model, still in read mode.
            Picking::Plan if index != command::KEEP_PLANNING => {
                self.planning = false;
                Some(Command::AcceptPlan { clear: index == 1 })
            }
            Picking::Plan | Picking::Status | Picking::Mcp | Picking::Permissions => None,
            Picking::Fork => self.fork_from(index),
            Picking::Effort => Some(Command::SetEffort(
                index
                    .checked_sub(1)
                    .and_then(|level| config::EFFORTS.get(level).copied()),
            )),
            Picking::Theme => self.choose_theme(index),
            Picking::Remote => {
                self.choose_remote(index);
                None
            }
            Picking::Modes => self.pick_mode(index),
            Picking::TakeOver(id) => (index == 0).then(|| self.quit_to(id)),
            Picking::Autonomy(switches) => self.turn(switches, index),
            Picking::Settings => {
                self.open_choices(Setting::ALL.get(index).copied()?);
                None
            }
            Picking::Setting(setting) => self.choose(setting, index),
        }
    }

    /// What closing the list `picking` does: a setting's choices go back
    /// to the panel.
    fn closed(&mut self, picking: Picking) {
        if let Picking::Setting(setting) = picking {
            self.open_panel(setting);
        }
    }

    /// Completes the model a `/model` line names, or the `@path` that ends
    /// any other, as far as the names that match agree, or lists them.
    fn complete(&mut self) {
        let (line, at_end) = self.input.text();
        if !at_end || self.input.searching() {
            return;
        }
        let completion = if line.starts_with("/model ") {
            command::complete_model(line, &self.models)
        } else {
            self.path_entries
                .as_ref()
                .and_then(|entries| command::complete_path(line, entries))
        };
        match completion {
            Some(Completion::Line(line)) => self.input.replace(line),
            Some(Completion::Candidates(names)) => {
                let shown: Vec<String> = names
                    .iter()
                    .map(|name| format!("  {}", self.redactor.redact(name)))
                    .collect();
                self.transcript.notice(&shown);
            }
            None => {}
        }
    }

    /// What `/goal` followed by `text` does: shows the goal, clears it,
    /// or sets the condition.
    fn goal_command(&mut self, text: String) -> Option<Command> {
        if text.is_empty() {
            self.show_goal();
            return None;
        }
        if command::GOAL_CLEARS.contains(&text.to_lowercase().as_str()) {
            return Some(Command::ClearGoal);
        }
        Some(Command::SetGoal(Submission {
            text,
            source: InputSource::Tui,
        }))
    }

    /// Shows what `/goal` alone shows: the condition, its time and state,
    /// and the judge's last reason; or how to set one.
    fn show_goal(&mut self) {
        let lines = match self.status.goal() {
            Some(goal) => {
                let time = status::elapsed(Instant::now().saturating_duration_since(goal.since));
                let state = if goal.paused { "paused" } else { "running" };
                let turns = if goal.turns == 1 { "turn" } else { "turns" };
                let mut lines = vec![
                    format!("goal: {}", goal.condition),
                    format!("{state} for {time}, {} {turns}", goal.turns),
                ];
                lines.extend(
                    goal.reason
                        .iter()
                        .map(|reason| format!("last verdict: {reason}")),
                );
                lines.push("/goal clear stops it".to_owned());
                lines
            }
            None => vec!["No goal is set: /goal <condition> sets one.".to_owned()],
        };
        self.transcript.notice(&lines);
    }

    /// Lists the sessions to resume, picks one, or says how.
    fn resume_command(&mut self, resume: &ResumeCommand) -> Option<Command> {
        match resume {
            ResumeCommand::List => {
                let listed = self.list_sessions()?;
                self.listed = listed.iter().map(|session| session.id).collect();
                self.picker = ResumeList::new(listed).map(Open::Resume);
                None
            }
            ResumeCommand::Pick(number) => {
                if self.listed.is_empty() {
                    self.listed = self
                        .list_sessions()
                        .unwrap_or_default()
                        .iter()
                        .map(|session| session.id)
                        .collect();
                }
                if let Some(&picked) = self.listed.get(*number - 1) {
                    return self.resume(picked);
                }
                self.transcript.notice(&[format!(
                    "there's no session {number}; /resume alone lists this folder's others"
                )]);
                None
            }
            ResumeCommand::Usage => {
                self.transcript.notice(&[RESUME_USAGE]);
                None
            }
        }
    }

    /// This folder's other sessions, last used first; `None`, said, when
    /// there are none or they can't be read.
    fn list_sessions(&mut self) -> Option<Vec<Resumable>> {
        match self.sessions.as_ref().map(|sessions| sessions.list()) {
            Some(Ok(listed)) if !listed.is_empty() => Some(listed),
            Some(Err(error)) => {
                self.transcript
                    .notice(&[format!("the sessions can't be read: {error}")]);
                None
            }
            _ => {
                self.transcript.notice(&["no other session in this folder"]);
                None
            }
        }
    }

    /// Whether `key` closes the list open and goes into the input.
    fn types_over(&self, key: KeyEvent) -> bool {
        matches!(key.code, KeyCode::Char(_))
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && (self.typing() == Typing::Closes || self.slash_opens_menu(key.code))
    }

    /// Whether the input holds a draft, or a search for one, under the
    /// offer to accept a plan, when no key accepts it.
    const fn draft_answers_offer(&self) -> bool {
        self.offer_open() && (!self.input.is_empty() || self.input.searching())
    }

    /// Whether `code` goes to the input under the offer to accept a plan:
    /// what you type, and a draft's every key but the Esc that closes the
    /// offer.
    const fn offer_yields(&self, code: KeyCode) -> bool {
        match code {
            KeyCode::Char(_) => self.offer_open(),
            KeyCode::Esc => self.offer_open() && self.input.searching(),
            _ => self.draft_answers_offer(),
        }
    }

    /// What typing does to the list open, as its keys' line says.
    fn typing(&self) -> Typing {
        if self.draft_answers_offer() {
            let (typed, _) = self.input.text();
            // A search or the menu has Enter, and a blank draft isn't sent.
            if self.input.searching() || self.menu_typed().is_some() || typed.trim().is_empty() {
                Typing::Holds(command::KEEP_PLANNING)
            } else {
                Typing::Answers(command::KEEP_PLANNING)
            }
        } else if self.typing_reaches_input() && !self.offer_open() {
            Typing::Closes
        } else {
            Typing::Ignored
        }
    }

    /// Closes the offer to accept a plan, even one a question covers, for
    /// something other than its own keys.
    fn close_offer(&mut self) {
        if matches!(&self.picker, Some(Open::Picker(_, Picking::Plan))) {
            self.offer_closed = Some(self.confirmations);
            self.picker = None;
        }
    }

    /// Takes the question [`Self::close_offer`] closed, if it closed one.
    pub(crate) fn take_offer_closed(&mut self) -> Option<Question> {
        self.offer_closed.take().map(Question::Confirmation)
    }

    /// What `code`, typed at `now`, does to the list open.
    fn picker_key(&mut self, code: KeyCode, now: Instant) -> Option<Command> {
        let list = self.picker.as_mut()?;
        if list.filters() && matches!(code, KeyCode::Char(_) | KeyCode::Backspace) {
            self.typed = Some(now);
        }
        let picked = match list {
            Open::Picker(picker, picking) => (picker.key(code), Some(*picking)),
            Open::Resume(list) => (list.key(code), None),
            Open::Changes(_) => return self.changes_key(code),
        };
        match picked {
            (Picked::Open, _) => None,
            (Picked::Closed, picking) => {
                self.picker = None;
                if let Some(picking) = picking {
                    self.closed(picking);
                }
                None
            }
            (Picked::Chosen(index), Some(picking)) => {
                self.picker = None;
                self.picked(picking, index)
            }
            (Picked::Chosen(index), None) => {
                let picked = self.listed.get(index).copied();
                self.picker = None;
                self.resume(picked?)
            }
        }
    }

    /// Ends this session to open `id` next, once you say to take it over
    /// where another terminal holds it.
    fn resume(&mut self, id: SessionId) -> Option<Command> {
        if self
            .sessions
            .as_ref()
            .is_some_and(|sessions| sessions.held(id))
        {
            let choices = TAKE_OVER_CHOICES.map(str::to_owned).to_vec();
            self.confirmations += 1;
            self.picker = Picker::new(
                "That session is open in another terminal. Take it over?",
                choices,
                0,
            )
            .map(|picker| Open::Picker(picker, Picking::TakeOver(id)));
            return None;
        }
        Some(self.quit_to(id))
    }

    /// Ends this session to open `id` next.
    fn quit_to(&mut self, id: SessionId) -> Command {
        self.next = Some(Next::Resume(id));
        Command::Quit
    }

    /// `text` sent as Enter sends it typed into an empty input, as the
    /// phone's text box sends it: blank, it sends nothing; otherwise it
    /// joins the input's history. What the input holds is left alone.
    pub(crate) fn submit(&mut self, text: String) -> Option<Command> {
        if text.trim().is_empty() {
            return None;
        }
        self.input.remember(text.clone());
        self.submitted(text)
    }

    fn submitted(&mut self, text: String) -> Option<Command> {
        self.close_offer();
        if command::carries_a_secret(&text) {
            self.input.forget(&text);
        } else {
            self.keep(&text);
        }
        match command::parse(text) {
            Typed::Permissions(asked) => self.permissions_command(asked),
            Typed::Compact(focus) => Some(Command::Compact(focus)),
            Typed::Undo => Some(Command::Undo { confirmed: None }),
            Typed::Diff => Some(self.open_changes()),
            Typed::Find(words) => self.find_asked(words),
            Typed::Fork => self.open_fork(),
            Typed::Effort => {
                self.pick_effort();
                None
            }
            Typed::Theme => {
                self.pick_theme();
                None
            }
            Typed::Mcp(words) => self.mcp_command(words),
            Typed::Doctor => {
                self.doctor_command();
                None
            }
            Typed::Config => {
                self.open_panel(Setting::Model);
                None
            }
            Typed::Clear => {
                self.next = Some(Next::New);
                Some(Command::Quit)
            }
            Typed::Setup => self.setup_command(),
            Typed::Help => {
                self.transcript.notice(&command::help());
                None
            }
            Typed::Cost => {
                self.transcript.notice(&self.status.cost());
                None
            }
            Typed::Tasks => {
                self.open_tasks();
                None
            }
            Typed::Goal(text) => self.goal_command(text),
            Typed::Remote(line) => {
                self.remote_command(&line);
                None
            }
            Typed::Plan(task) => self.plan_command(&task),
            Typed::Init(extra) => Some(Command::Submit(Submission {
                text: command::init_prompt(&extra),
                source: InputSource::Tui,
            })),
            Typed::Input(text) => match command::named(&text) {
                Some(name) if !self.menu.knows(name) && !self.find_skills().knows(name) => {
                    self.transcript.notice(&[format!(
                        "/{name} isn't a command; /help lists them. Start with a space to send it as a message."
                    )]);
                    None
                }
                _ => Some(Command::Submit(Submission {
                    text,
                    source: InputSource::Tui,
                })),
            },
            Typed::Quit => Some(Command::Quit),
            Typed::Resume(resume) => self.resume_command(&resume),
            Typed::Model(ModelCommand::Switch(model)) => Some(Command::SetModel(Binding {
                endpoint: model.endpoint.into(),
                model: model.model.into(),
                effort: None,
            })),
            Typed::Model(ModelCommand::List) => {
                self.pick_model();
                None
            }
            Typed::Model(ModelCommand::Usage) => {
                self.transcript.notice(&[MODEL_USAGE]);
                None
            }
        }
    }

    /// `/plan`: plans `task`, or says how to use it without one.
    fn plan_command(&mut self, task: &str) -> Option<Command> {
        if task.is_empty() {
            self.transcript.notice(&[command::PLAN_USAGE]);
            return None;
        }
        self.planning = true;
        Some(Command::Plan(command::plan_prompt(task)))
    }

    /// Keeps `text`, just sent, for later sessions, redacted, or says why
    /// it couldn't.
    fn keep(&mut self, text: &str) {
        let kept = self
            .prompts
            .as_ref()
            .map(|prompts| prompts.keep(&self.redactor.redact(text)));
        if let Some(Err(error)) = kept {
            self.transcript.notice(&[format!(
                "What you sent isn't kept for later sessions: {error}"
            )]);
        }
    }

    /// Inserts pasted text into the input, closing a list that yields to
    /// typing, or into the filter of a list that filters while no
    /// question covers it.
    pub fn paste(&mut self, text: &str) {
        self.paste_at(text, Instant::now());
    }

    /// As [`App::paste`], of text pasted at `now`.
    fn paste_at(&mut self, text: &str, now: Instant) {
        self.typed = Some(now);
        let in_view = self.question().is_none();
        match &mut self.picker {
            Some(Open::Resume(list)) if in_view => return list.filter_more(text),
            Some(Open::Picker(picker, _)) if in_view && picker.filter().is_some() => {
                return picker.filter_more(text);
            }
            Some(Open::Picker(..) | Open::Resume(_) | Open::Changes(_)) | None => {}
        }
        if self.typing() == Typing::Closes {
            self.picker = None;
        }
        self.input.paste(text);
        self.refresh_menu();
    }

    /// The transcript lines finished since the last call, wrapped to
    /// `width`, for the scrollback.
    pub fn take_finished(&mut self, width: u16) -> Vec<Line<'static>> {
        fit_units(self.transcript.take_finished(), width)
            .into_iter()
            .flatten()
            .map(|(line, _)| line)
            .collect()
    }

    /// The units finished after the first `from`, each wrapped to `width`,
    /// for a fullscreen view; each view keeps those it has, so the desk's
    /// and the phone's are drawn from the same units.
    pub(crate) fn finished_units(&self, from: usize, width: u16) -> Vec<Vec<Fitted>> {
        fit_units(self.transcript.finished_after(from), width)
    }

    /// The thread or command output open: which it is, its heading cut to
    /// `width`, the rest wrapped to it, and how many lines of it are gone;
    /// `None` when none is open.
    pub(crate) fn thread(
        &self,
        width: u16,
    ) -> Option<(String, Line<'static>, Vec<Vec<Fitted>>, usize)> {
        let task = self.thread_key()?;
        let (head, body) = match &self.picker {
            Some(Open::Changes(view)) if task.starts_with("file") => {
                let (head, body) = view.file(&self.redactor)?;
                let head = screen::cut(&head, width);
                let pieces = counted(&head, Style::new()).into_iter();
                let line = pieces.map(|(piece, style)| Span::styled(piece.to_owned(), style));
                (line.collect(), body)
            }
            Some(Open::Picker(..) | Open::Resume(_) | Open::Changes(_)) | None => {
                let (head, body) = self.thread_parts()?;
                (Line::from(screen::cut(&head, width)), body)
            }
        };
        let rest = fit_units(body.iter().map(Vec::as_slice), width);
        Some((task, head, rest, self.dropped_lines()))
    }

    /// What [`Self::thread`] shows, named: an open file of the review view,
    /// unless an approval's request shows in front, or the thread or command
    /// output open.
    pub(crate) fn thread_key(&self) -> Option<String> {
        match &self.picker {
            Some(Open::Changes(view)) if self.prompt.is_none() && view.is_open() => {
                Some(format!("file {}", view.selected))
            }
            Some(Open::Picker(..) | Open::Resume(_) | Open::Changes(_)) | None => {
                self.viewing().map(|task| format!("{task:?}"))
            }
        }
    }

    /// The reply still arriving and the input queued behind it, wrapped to
    /// `width`, which the fullscreen view shows below the finished units.
    pub(crate) fn reply(&self, width: u16) -> Vec<Fitted> {
        fit_units(self.transcript.live().iter().map(Vec::as_slice), width).concat()
    }

    /// Where the terminal draws.
    pub(crate) const fn screen(&self) -> Screen {
        self.screen
    }

    /// The whole transcript wrapped to `width`, for the scrollback written
    /// again after a resize: its newest 10,000 rows, then a dim
    /// line saying older ones were left out, if they were.
    pub fn take_all_finished(&mut self, width: u16) -> Vec<Line<'static>> {
        let units = self.transcript.take_all_finished();
        let total = units.len();
        let mut newest = Vec::new();
        let mut count = 0;
        for unit in units.rev() {
            if count >= REWRITTEN_ROWS {
                break;
            }
            let lines = screen::fit_unit(unit, width);
            count += lines.len();
            newest.push(lines);
        }
        let left_out = count > REWRITTEN_ROWS || newest.len() < total;
        let mut lines: Vec<_> = newest.into_iter().rev().flatten().collect();
        lines.drain(..lines.len().saturating_sub(REWRITTEN_ROWS));
        if left_out {
            let mut notice = Row::default();
            notice.push(NOT_REWRITTEN, theme::style(Role::Dim));
            lines.extend(notice.wrap(width));
        }
        lines
    }

    /// How long the turn, `!command` or summary under way has run at `now`,
    /// or else the longest-running background agent or command; `None` when
    /// nothing runs.
    #[must_use]
    pub(crate) fn running_time(&self, now: Instant) -> Option<Duration> {
        let background = [
            self.agents_since(),
            self.commands_since(),
            self.doctor_since(),
        ]
        .into_iter()
        .flatten()
        .min()
        .map(|since| now.saturating_duration_since(since));
        self.status.running_for(now).or(background)
    }

    /// How many rows the viewport wants at `width` on `screen`; in
    /// fullscreen, the reply and a list are drawn above it, so they
    /// aren't counted.
    #[must_use]
    pub fn height(&self, width: u16, screen: Screen) -> usize {
        let view = self.view(width, Instant::now(), screen);
        view.live.len() + view.input.len() + FIXED_ROWS
    }

    /// The viewport at `width` and `now` on `screen`: from top to bottom
    /// the reply or the thread open, the question open, or in scrollback
    /// the list open, and the activity line, which `/tasks` and a thread
    /// stand in for.
    fn view(&self, width: u16, now: Instant, screen: Screen) -> View {
        let (input, cursor) = self.input.layout(width, &self.redactor);
        let question = self.question_rows(width);
        let list = self.list_rows(width);
        // The fullscreen view draws a list over the conversation instead.
        let (prompt, selected) = match (screen, question, list) {
            (_, Some(question), _) => (Some(question), None),
            (Screen::Scrollback, None, Some((rows, selected))) => (Some(rows), selected),
            (_, None, None) => (
                self.tasks_rows(width, now)
                    .or_else(|| self.doctor_rows(now)),
                None,
            ),
            (Screen::Fullscreen, None, Some(_)) => (None, None),
        };
        // The fullscreen view draws a thread in the conversation's place.
        let reply = match (self.thread_units(), screen) {
            (Some(thread), Screen::Scrollback) => thread,
            (None, Screen::Scrollback) => self.transcript.live(),
            (_, Screen::Fullscreen) => Vec::new(),
        };
        let activity = (self.viewing().is_none() && self.tasks.is_none())
            .then(|| self.activity_line(width, now))
            .flatten()
            .map(|line| vec![line]);
        let fit = |unit: &Vec<Row>| screen::fit_unit(unit, width);
        let mut live: Vec<_> = reply.iter().flat_map(fit).collect();
        // One blank row sets the conversation off from what is below it.
        live.push(Line::default());
        let question = (self.question().is_some() && !self.answers_blocked).then_some(live.len());
        let selected = prompt
            .as_ref()
            .zip(selected)
            .map(|(rows, row)| live.len() + screen::fitted_at(rows, width, row));
        live.extend(prompt.iter().chain(activity.as_ref()).flat_map(fit));
        View {
            live,
            question,
            selected,
            input,
            cursor,
            status: if self.again == Some(Again::Exit) {
                Line::styled(EXIT_AGAIN, theme::style(Role::Dim))
            } else {
                // The status line says "needs you" for a question open.
                self.status.line(width, self.prompt.is_some(), now)
            },
        }
    }

    /// The question open: a pairing, an approval or a confirmation, or what
    /// stands in for it while answers wait.
    fn question_rows(&self, width: u16) -> Option<Vec<Row>> {
        if self.answers_blocked && self.question().is_some() {
            return Some(vec![Row::plain("Review the display above.")]);
        }
        self.pairing
            .as_ref()
            .map(|(picker, _)| picker.rows(width, Typing::Ignored, &self.redactor))
            .or_else(|| self.prompt.as_ref().map(|prompt| prompt.rows(width)))
            .or_else(|| {
                self.picker
                    .as_ref()
                    .filter(|_| self.question().is_some())
                    .and_then(|open| match open {
                        Open::Picker(picker, _) => {
                            Some(picker.rows(width, self.typing(), &self.redactor))
                        }
                        Open::Resume(_) | Open::Changes(_) => None,
                    })
            })
    }

    /// The list opened from the input, or the `/` menu, while no question
    /// is open, with where among its rows the selection is.
    fn list_rows(&self, width: u16) -> Option<(Vec<Row>, Option<usize>)> {
        if self.question().is_some() {
            return None;
        }
        match &self.picker {
            Some(Open::Picker(picker, _)) => Some((
                picker.rows(width, self.typing(), &self.redactor),
                picker.selected_row(),
            )),
            Some(Open::Resume(list)) => Some(list.rows(width, SystemTime::now(), &self.redactor)),
            // The full-screen view shows an open file in the conversation's
            // place.
            Some(Open::Changes(view)) => view.list_rows(&self.redactor).or_else(|| {
                let scrollback = self.screen == Screen::Scrollback;
                let (head, body) = scrollback.then(|| view.file(&self.redactor)).flatten()?;
                // Scrolled by screen rows, so a line longer than the screen
                // can be read whole; the live area keeps its newest rows, so
                // the heading goes under the file, where it stays in view.
                let lines = screen::fit_unit(&body.concat(), width);
                view.rows.set(lines.len());
                let shown = lines.len().saturating_sub(view.up).max(1);
                let mut rows: Vec<Row> = lines
                    .into_iter()
                    .take(shown)
                    .map(|line| {
                        let mut row = Row::default();
                        for span in &line.spans {
                            row.push(&span.content, span.style);
                        }
                        row
                    })
                    .collect();
                let mut heading = Row::default();
                push_counted(&mut heading, &head, Style::new());
                rows.push(heading);
                Some((rows, None))
            }),
            None => self.menu_typed().map(|typed| self.menu.rows(typed, width)),
        }
    }

    /// The list opened from the input, or the `/` menu, wrapped to `width`,
    /// which the fullscreen view draws over the conversation's foot, with
    /// the line where its selection begins.
    pub(crate) fn listed(&self, width: u16) -> (Vec<Line<'static>>, Option<usize>) {
        self.list_rows(width)
            .map_or_else(Default::default, |(rows, selected)| {
                let at = selected.map(|row| screen::fitted_at(&rows, width, row));
                (screen::fit_unit(&rows, width), at)
            })
    }

    /// Draws the viewport into `area` of `frame` on `screen`: the rule and
    /// the status line always, then as much of the input as fits around
    /// the cursor, and the newest live rows in what is left, down to no
    /// further than a list's selection.
    pub(crate) fn draw(&self, frame: &mut Frame<'_>, area: Rect, screen: Screen) -> Drawn {
        let view = self.view(area.width, Instant::now(), screen);
        let height = usize::from(area.height);
        let input_room = height.saturating_sub(FIXED_ROWS).max(1);
        let cursor_row = view.cursor.map_or(0, |cursor| usize::from(cursor.y));
        let skip = cursor_row.saturating_sub(input_room - 1);
        let mut draft: Vec<_> = view.input.into_iter().skip(skip).take(input_room).collect();
        let live_room = height.saturating_sub(FIXED_ROWS + draft.len());
        // Rows above the room go, but never the list's selection.
        let older = view
            .live
            .len()
            .saturating_sub(live_room)
            .min(view.selected.unwrap_or(usize::MAX));
        let question_shown = view.question.is_some_and(|first| older <= first);
        let live: Vec<_> = view.live.into_iter().skip(older).collect();
        let rows = |count: usize| Constraint::Length(u16::try_from(count).unwrap_or(u16::MAX));
        let [live_area, rule_area, input_area, status_area] =
            Layout::vertical([rows(live_room), rows(1), rows(draft.len()), rows(1)]).areas(area);
        let rule = crate::mark::rule().repeat(usize::from(area.width));
        frame.render_widget(Paragraph::new(live), live_area);
        frame.render_widget(
            Paragraph::new(rule).style(theme::style(Role::Dim)),
            rule_area,
        );
        for ((line, _), row) in draft.iter().zip(input_area.rows()) {
            frame.render_widget(line, row);
        }
        frame.render_widget(Paragraph::new(view.status), status_area);
        // A cursor with no cell of the input to sit in, or while something
        // else takes what you type, stays hidden.
        if self.typing_reaches_input()
            && let Some(cursor) = view.cursor
            && let Ok(row) = u16::try_from(usize::from(cursor.y) - skip)
            && row < input_area.height
            && cursor.x < input_area.width
        {
            frame.set_cursor_position(Position::new(input_area.x + cursor.x, input_area.y + row));
        }
        let mut draft_area = input_area;
        if self.input.searching() {
            draft.clear();
            draft_area.height = 0;
        } else if let Some((first, _)) = draft.first() {
            // The prompt and the hang are as wide as each other.
            let lead = first.spans[0].content.cell_width();
            draft_area.x += lead;
            draft_area.width -= lead;
            for (line, _) in &mut draft {
                line.spans.remove(0);
            }
        }
        Drawn {
            question_shown,
            draft,
            draft_area,
        }
    }
}

/// Each of `units` wrapped to `width`.
fn fit_units<'a>(units: impl IntoIterator<Item = &'a [Row]>, width: u16) -> Vec<Vec<Fitted>> {
    units
        .into_iter()
        .map(|unit| screen::fit_unit_joined(unit, width))
        .collect()
}

/// What Shift+Tab switches to from `current`: ask, allow and read in turn,
/// then auto without the sandbox when `unsandboxed` says it was chosen
/// before, then auto in the sandbox when `auto` says it can be had.
const fn cycled(current: ModeChoice, auto: bool, unsandboxed: bool) -> ModeChoice {
    use ModeChoice::{AutoWithoutSandbox, Mode};
    use PermissionMode::{Allow, Ask, Auto, Read};
    match current {
        Mode(Ask) => Mode(Allow),
        Mode(Allow) => Mode(Read),
        Mode(Read) if unsandboxed => AutoWithoutSandbox,
        Mode(Read) | AutoWithoutSandbox if auto => Mode(Auto),
        Mode(Read | Auto) | AutoWithoutSandbox => Mode(Ask),
    }
}

/// The sandbox's check once a switch to auto ran it: `● sandbox ready`.
fn sandbox_ready_row() -> Row {
    let mut row = Row::new(crate::mark::Mark::Finished.lead(), vec![Span::raw("  ")]);
    row.push("sandbox ready", Style::new());
    row
}

#[cfg(test)]
mod tests;
