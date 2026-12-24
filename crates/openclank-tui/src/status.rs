//! The status line under the input: what the session is doing first, with
//! "working" and how long while a turn runs, or how long and why while a
//! failed request waits to be sent again, then "esc to stop", the
//! permission mode, the model by its short name, what the session has
//! spent, how full the context is, the Git branch and a hint, each taken
//! from the records and the meter as they arrive. Too narrow, it keeps
//! whole parts by importance.

use crate::remote::RemoteState;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use openclank_core::frontend::{ContextUse, Event, EventKind, Retry};
use openclank_core::permissions::ModeChoice;
use openclank_core::provider::{MAX_ATTEMPTS, ModelRef, ProviderError};
use openclank_core::record::{
    Effort, Goal, InputSource, Money, PermissionMode, RecordBody, Refusal, RequestOutcome,
    Spending, Usage,
};
use openclank_core::tools::command::AutoRuns;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::mark::{self, Mark};
use crate::settings::{UsageShown, effort_name};
use crate::theme::{self, Role};
use crate::{row, screen};

/// Gives a model's short name, as the catalog has it.
pub(crate) type Names = Box<dyn Fn(&ModelRef) -> Option<String>>;

/// Says what a model's requests cost.
pub(crate) type Prices = Box<dyn Fn(&ModelRef) -> Price>;

/// What a model's requests cost, as the status line shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Price {
    /// The catalog prices it.
    #[default]
    Known,
    /// It may cost something no price says.
    Unknown,
    /// It runs on this computer, so it costs nothing.
    Local,
}

/// What the status line shows.
#[derive(Default)]
pub(crate) struct Status {
    /// The session's model, as `endpoint/model`, from the header or the
    /// latest switch.
    model: Option<String>,
    /// When a failed request is retried, and why, while it waits.
    retry: Option<(Instant, Retry)>,
    /// The goal `/goal` set, while one is.
    goal: Option<Pursued>,
    /// What the phone remote is doing.
    pub(crate) remote: RemoteState,
    /// Why the phone remote didn't pair the last phone you said yes to,
    /// shown in place of what it's doing.
    pub(crate) remote_problem: Option<String>,
    /// The session model's effort, from the same record; `None` for the
    /// model's own default.
    effort: Option<Effort>,
    /// The model the open turn runs on, which a planner or the
    /// fallback can make another.
    running: Option<String>,
    /// As last recorded, auto as `auto` said then.
    mode: Option<ModeChoice>,
    /// How auto runs commands, as the engine last said.
    pub(crate) auto: AutoRuns,
    /// Whether Shift+Tab reaches auto without the sandbox: from a launch
    /// with `--no-sandbox` or with that mode saved, or once the engine said
    /// auto runs without it.
    pub(crate) unsandboxed_key: bool,
    /// The session's own, from the meter.
    spent: Spending,
    /// What the agents it delegated to spent, from their records.
    agents: Spending,
    /// How full the window was after the last request; `None` before one.
    context: Option<ContextUse>,
    /// The tokens of every request the records hold, resumed ones and the
    /// agents' included.
    used: Usage,
    requests: u64,
    /// What each model spent, the agents' included, its tokens, and on how
    /// many requests, in the order first used.
    by_model: Vec<(String, Spending, Usage, u64)>,
    /// The model of the session's request in flight.
    requesting: Option<String>,
    /// A turn is open.
    turn: bool,
    /// A `!command` or a compaction's summary is running outside a turn.
    working: bool,
    /// When the turn, `!command` or summary under way began.
    since: Option<Instant>,
    /// The catalog's short name of a model, such as `Haiku 5.5`; `None`
    /// for a model it doesn't know.
    pub(crate) names: Option<Names>,
    /// What each model costs; without it, every price is known.
    pub(crate) prices: Option<Prices>,
    /// What the line shows of the session's use.
    pub(crate) usage: UsageShown,
    /// The top of the workspace's Git working tree; `None` outside Git.
    pub(crate) git_root: Option<PathBuf>,
    /// As `HEAD` named it when the session opened, or when the last turn or
    /// `!command` ended, which may have switched it.
    branch: Option<String>,
}

impl Status {
    /// Takes in one event.
    pub(crate) fn apply(&mut self, event: &Event) {
        match &event.kind {
            EventKind::Meter(cost) => self.spent = *cost,
            EventKind::Context(context) => self.context = Some(*context),
            EventKind::Record(appended) => self.record(&appended.record.body),
            EventKind::Retrying(retry) => {
                self.retry = Some((Instant::now() + retry.delay, retry.clone()));
            }
            EventKind::AutoRuns(runs) => {
                self.auto = *runs;
                self.unsandboxed_key |= *runs == AutoRuns::Unsandboxed;
            }
            EventKind::TextDelta { .. }
            | EventKind::ReasoningDelta { .. }
            | EventKind::Change { .. }
            | EventKind::Permissions(_)
            | EventKind::UndoAsks { .. }
            | EventKind::Changes { .. }
            | EventKind::Forked { .. }
            | EventKind::CommandOutput { .. }
            | EventKind::Found(_) => {}
        }
    }

    /// Takes in one record, and notes when what runs began.
    pub(crate) fn record(&mut self, body: &RecordBody) {
        self.take(body);
        if self.working() {
            self.since.get_or_insert_with(Instant::now);
        } else {
            self.since = None;
        }
    }

    fn take(&mut self, body: &RecordBody) {
        // A new attempt, or the end of what waited, ends the wait.
        if matches!(
            body,
            RecordBody::RequestStarted(_) | RecordBody::TurnFinished(_) | RecordBody::Error(_)
        ) {
            self.retry = None;
        }
        match body {
            RecordBody::Header(header) => {
                self.model = Some(header.model.to_string());
                self.effort = header.model.effort;
            }
            RecordBody::Model(set) => {
                self.model = Some(set.model.to_string());
                self.effort = set.model.effort;
            }
            RecordBody::Mode(set) => {
                self.mode = Some(match (set.mode, self.auto) {
                    (PermissionMode::Auto, AutoRuns::Unsandboxed) => ModeChoice::AutoWithoutSandbox,
                    (mode, _) => mode.into(),
                });
            }
            RecordBody::RequestOutcome(outcome) => {
                self.used = self.used.saturating_add(outcome.usage);
                self.requests = self.requests.saturating_add(1);
                let model = self.requesting.clone();
                self.count(model, outcome);
            }
            RecordBody::TurnStarted(started) => {
                self.turn = true;
                self.running = Some(started.model.to_string());
                if let Some(goal) = &mut self.goal {
                    goal.turns += 1;
                }
            }
            RecordBody::TurnFinished(_) => {
                self.turn = false;
                self.running = None;
                self.read_branch();
            }
            RecordBody::Goal(goal) => {
                // The judge's request, outside a turn, has ended.
                self.working = false;
                self.take_goal(goal);
            }
            RecordBody::UserInput(input) if input.source != InputSource::Goal => {
                if let Some(goal) = &mut self.goal {
                    goal.paused = false;
                }
            }
            // Outside a turn, a request is a compaction's summary, which a
            // cancel stops as it stops a turn.
            RecordBody::CommandStarted(_) => self.working = true,
            RecordBody::RequestStarted(started) => {
                self.requesting = Some(format!("{}/{}", started.endpoint, started.model));
                if self.turn {
                    // The fallback model takes over inside a turn.
                    self.running.clone_from(&self.requesting);
                } else {
                    self.working = true;
                }
            }
            RecordBody::Compacted(_) | RecordBody::CompactedInTurn(_) => {
                self.working = false;
                self.context = None;
            }
            // A compaction that did not happen ends with its own error.
            RecordBody::Error(error) if error.is(Refusal::Compact) => self.working = false,
            RecordBody::CommandRan(_) => {
                self.working = false;
                self.read_branch();
            }
            // Nothing that was running when the session ended runs again.
            RecordBody::Shutdown(_) | RecordBody::Resumed => {
                self.turn = false;
                self.running = None;
                self.working = false;
            }
            RecordBody::Repair(_)
            | RecordBody::Error(_)
            | RecordBody::UserInput(_)
            | RecordBody::InputReturned(_)
            | RecordBody::InputDelivered(_)
            | RecordBody::SkillLoaded(_)
            | RecordBody::FileAttached(_)
            | RecordBody::ImageAttached(_)
            | RecordBody::ModelOutput(_)
            | RecordBody::ToolCall(_)
            | RecordBody::ApprovalRequested(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ToolOutcome(_)
            | RecordBody::HookRan(_)
            | RecordBody::FileBefore(_)
            | RecordBody::TurnFiles(_)
            | RecordBody::Undone(_)
            | RecordBody::Delegated(_)
            | RecordBody::AgentReport(_)
            | RecordBody::BackgroundCommandEnded(_)
            | RecordBody::ChildOf(_) => {}
        }
    }

    /// Counts a delegated agent's request of `model`, which ended as
    /// `outcome`, with the session's.
    pub(crate) fn agent_request(&mut self, model: Option<String>, outcome: &RequestOutcome) {
        self.used = self.used.saturating_add(outcome.usage);
        self.requests = self.requests.saturating_add(1);
        self.agents = self
            .agents
            .checked_add(outcome.cost_usd)
            .unwrap_or(self.agents);
        self.count(model, outcome);
    }

    /// Counts one request of `model` that ended as `outcome`.
    fn count(&mut self, model: Option<String>, outcome: &RequestOutcome) {
        let Some(model) = model else { return };
        let cost = outcome.cost_usd;
        if let Some((_, spent, used, requests)) =
            self.by_model.iter_mut().find(|(held, ..)| *held == model)
        {
            *spent = spent.checked_add(cost).unwrap_or(*spent);
            *used = used.saturating_add(outcome.usage);
            *requests = requests.saturating_add(1);
        } else {
            let spent = Spending::default().checked_add(cost).unwrap_or_default();
            self.by_model.push((model, spent, outcome.usage, 1));
        }
    }

    /// What the session and its agents spent.
    fn total(&self) -> Spending {
        Spending {
            usd: self
                .spent
                .usd
                .checked_add(self.agents.usd)
                .unwrap_or(self.spent.usd),
            unpriced: self.spent.unpriced || self.agents.unpriced,
        }
    }

    /// Reads the branch again from the working tree's `HEAD`.
    pub(crate) fn read_branch(&mut self) {
        self.branch = self
            .git_root
            .as_deref()
            .and_then(openclank_core::workspace::branch);
    }

    /// Whether a turn is running.
    #[must_use]
    pub(crate) const fn working(&self) -> bool {
        self.turn || self.working
    }

    /// How long the turn, `!command` or summary under way has run, at
    /// `now`; `None` when nothing runs.
    pub(crate) fn running_for(&self, now: Instant) -> Option<Duration> {
        self.since
            .filter(|_| self.working())
            .map(|since| now.saturating_duration_since(since))
    }

    /// What the status line says of the phone remote: why a phone wasn't
    /// paired, or else what remote is doing.
    fn remote_part(&self) -> Option<Span<'static>> {
        self.remote_problem
            .as_deref()
            .or_else(|| self.remote.shown())
            .map(dim)
    }

    /// What the line leads with; `running` is how long the work under way
    /// has run.
    fn state(&self, needs_you: bool, running: Option<Duration>) -> State {
        let state = match (needs_you, running) {
            (true, _) => State::needs_you(),
            (false, Some(time)) => State::working(time),
            (false, None) => State::idle(),
        };
        // A retry's parts say what is happening, and need the room.
        if self.retry.is_some() {
            state.shortened()
        } else {
            state
        }
    }

    /// The line at `width` at `now`: the state first, ● needs you while
    /// `needs_you`. The state's mark, the mode and what the session has
    /// used are always there. While a request waits to retry, the time
    /// shows without "working". Too narrow for them, "working" goes, then
    /// an auto warning shortens, then the time goes. Each other part is
    /// kept by importance, only if it fits beside those kept: why a retry
    /// waits, how long, its count and a hint for a connection that failed,
    /// then "esc to stop", which "working" makes room for, the context,
    /// the model, the branch, the hint. Under the fewest columns the line
    /// is cut at the edge.
    #[must_use]
    pub(crate) fn line(&self, width: u16, needs_you: bool, now: Instant) -> Line<'static> {
        let running = self.running_for(now);
        let mut state = self.state(needs_you, running);
        let mode = self.mode.map(|choice| match (choice.mode(), self.auto) {
            (PermissionMode::Auto, AutoRuns::Unsandboxed) => Mode::Warning(NO_SANDBOX),
            (PermissionMode::Auto, AutoRuns::SandboxedWithNetwork) => Mode::Warning(NETWORK),
            (mode, _) => Mode::Plain(mode_name(mode)),
        });
        let mut parts = Vec::new();
        if let Some(mode) = mode {
            let (span, short) = mode.part();
            parts.push(Part {
                place: Place::Mode,
                span,
                short,
            });
        }
        parts.push(Part {
            place: Place::Cost,
            span: dim(&self.usage_part()),
            short: None,
        });
        let fits = |state: &State, parts: &[Part]| state.width(parts) <= width;
        if !fits(&state, &parts) {
            state = state.shortened();
        }
        if !fits(&state, &parts) {
            for part in &mut parts {
                part.shorten();
            }
        }
        // "needs you" outranks every part that may be left out: without room
        // for it, none of them shows.
        let crowded = !fits(&state, &parts);
        if crowded {
            state.label = None;
        }
        // The effort belongs to the session's model, not to another one a
        // planner runs the turn on.
        let effort = self
            .effort
            .filter(|_| self.running.is_none() || self.running == self.model)
            .map(|effort| format!("{}{}", mark::separator(), effort_name(effort)))
            .unwrap_or_default();
        let model = self
            .running
            .as_ref()
            .or(self.model.as_ref())
            .map(|model| dim(&format!("{}{effort}", self.name(model))));
        let waiting = self.retry.as_ref().filter(|_| running.is_some());
        let waiting = waiting.map_or_else(Vec::new, |(at, retry)| retry_parts(*at, retry, now));
        let optional = [
            (
                Place::Esc,
                running.filter(|_| !needs_you).map(|_| dim("esc to stop")),
            ),
            (
                Place::Goal,
                self.goal.as_ref().map(|goal| {
                    if goal.paused {
                        dim("goal paused")
                    } else {
                        dim(&format!(
                            "goal {}",
                            elapsed(now.saturating_duration_since(goal.since))
                        ))
                    }
                }),
            ),
            (Place::Remote, self.remote_part()),
            (
                Place::Context,
                self.context.map(|context| dim(&context_part(context))),
            ),
            (Place::Model, model),
            (Place::Branch, self.branch.as_deref().map(dim)),
            (
                Place::Hint,
                (running.is_none() && !needs_you).then(|| dim("? for help")),
            ),
        ];
        for (place, span) in waiting
            .into_iter()
            .map(|(place, text)| (place, Some(dim(&text))))
            .chain(optional)
            .filter(|_| !(crowded && needs_you))
        {
            if let Some(span) = span {
                let mut tried = parts.clone();
                tried.push(Part {
                    place,
                    span,
                    short: None,
                });
                let short = state.shortened();
                if place == Place::Esc && !fits(&state, &tried) && fits(&short, &tried) {
                    state = short;
                }
                if fits(&state, &tried) {
                    parts = tried;
                }
            }
        }
        parts.sort_by_key(|part| part.place);
        cut(state.spans(&parts), width)
    }

    /// What the line says of the session's use: what was spent, the tokens
    /// its requests read and wrote, or both, as `usage` says; the tokens
    /// alone for a model on this computer, which spends nothing; and "price
    /// unknown" with the tokens, from the start, for one without a price.
    fn usage_part(&self) -> String {
        let total = self.total();
        let tokens = tokens(all_tokens(self.used));
        let separator = mark::separator();
        match self.session_price() {
            Price::Local => tokens,
            Price::Unknown => {
                let spent = spent(Spending {
                    unpriced: true,
                    ..total
                });
                format!("{spent}{separator}{tokens}")
            }
            Price::Known => match self.usage {
                UsageShown::Cost => spent(total),
                UsageShown::Tokens => tokens,
                UsageShown::Both => format!("{}{separator}{tokens}", spent(total)),
            },
        }
    }

    /// What the session's model costs; known until the records name it.
    pub(crate) fn session_price(&self) -> Price {
        self.model
            .as_deref()
            .map_or(Price::Known, |model| self.price(model))
    }

    /// What `model`, an `endpoint/model`, costs; known when `prices` can't
    /// say.
    pub(crate) fn price(&self, model: &str) -> Price {
        match (&self.prices, model.parse::<ModelRef>()) {
            (Some(prices), Ok(model)) => prices(&model),
            _ => Price::Known,
        }
    }

    /// The short name of `model`, an `endpoint/model`: the catalog's name
    /// as `names` gives it, or else its id after the endpoint.
    fn name(&self, model: &str) -> String {
        let Ok(parsed) = model.parse::<ModelRef>() else {
            return model.to_owned();
        };
        self.names
            .as_ref()
            .and_then(|names| names(&parsed))
            .unwrap_or_else(|| parsed.model.to_string())
    }
}

/// The goal `/goal` set, as `/goal` alone shows it.
#[derive(Clone, Debug)]
pub(crate) struct Pursued {
    pub(crate) condition: String,
    /// When it was set.
    pub(crate) since: Instant,
    /// The turns since it was set.
    pub(crate) turns: u32,
    /// Kept for your next message.
    pub(crate) paused: bool,
    /// The judge's last reason.
    pub(crate) reason: Option<String>,
}

impl Status {
    /// Takes in what a goal's record says of it.
    fn take_goal(&mut self, goal: &Goal) {
        match goal {
            Goal::Set { condition } => {
                self.goal = Some(Pursued {
                    condition: condition.clone(),
                    since: Instant::now(),
                    turns: 0,
                    paused: false,
                    reason: None,
                });
            }
            Goal::Verdict { reason, .. } => {
                if let Some(goal) = &mut self.goal {
                    goal.reason = Some(reason.clone());
                }
            }
            Goal::Stopped { why } if why.pauses() => {
                if let Some(goal) = &mut self.goal {
                    goal.paused = true;
                }
            }
            Goal::Stopped { .. } => self.goal = None,
        }
    }

    /// The goal set, while one is.
    pub(crate) const fn goal(&self) -> Option<&Pursued> {
        self.goal.as_ref()
    }
}

/// Where a part goes on the line, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Cause,
    Network,
    Wait,
    Attempt,
    Esc,
    Goal,
    Remote,
    Mode,
    Model,
    Cost,
    Context,
    Branch,
    Hint,
}

/// One part of the line after the state, and the shorter form a
/// auto warning takes at the last.
#[derive(Clone)]
struct Part {
    place: Place,
    span: Span<'static>,
    short: Option<Span<'static>>,
}

impl Part {
    /// Takes the shorter form, if there is one.
    fn shorten(&mut self) {
        if let Some(short) = self.short.take() {
            self.span = short;
        }
    }
}

/// The mode as the line shows it: an auto warning in the warning
/// color, with its shorter form, or the mode's name.
#[derive(Clone, Copy)]
enum Mode {
    Warning(&'static str),
    Plain(&'static str),
}

impl Mode {
    fn part(self) -> (Span<'static>, Option<Span<'static>>) {
        match self {
            Self::Warning(text) => {
                let style = if text == NO_SANDBOX {
                    Mark::NeedsYou.style()
                } else {
                    dim_style()
                };
                let short = text
                    .strip_prefix("auto (")
                    .and_then(|rest| rest.strip_suffix(')'))
                    .unwrap_or(text);
                (Span::styled(text, style), Some(Span::styled(short, style)))
            }
            Self::Plain(text) => (dim(text), None),
        }
    }
}

/// What the line leads with: the state's mark, and "working" with the time
/// or "needs you" beside it.
struct State {
    mark: Span<'static>,
    label: Option<Span<'static>>,
    /// The time without "working", for a line too narrow for both or
    /// while a request waits to retry.
    short: Option<Span<'static>>,
}

impl State {
    fn idle() -> Self {
        Self {
            mark: Span::styled(Mark::Waiting.glyph(), Mark::Waiting.style()),
            label: None,
            short: None,
        }
    }

    /// While something runs: the working mark, moving, the word and the
    /// time.
    fn working(time: Duration) -> Self {
        let time_shown = elapsed(time);
        Self {
            mark: Span::styled(Mark::Working.glyph(), mark::working_at(time)),
            label: Some(dim(&format!("working {time_shown}"))),
            short: Some(dim(&time_shown)),
        }
    }

    fn needs_you() -> Self {
        let style = Mark::NeedsYou.style();
        Self {
            mark: Span::styled(Mark::NeedsYou.glyph(), style),
            label: Some(Span::styled("needs you", style)),
            short: None,
        }
    }

    /// The state with the shorter label, if there is one.
    fn shortened(&self) -> Self {
        Self {
            mark: self.mark.clone(),
            label: self.short.as_ref().or(self.label.as_ref()).cloned(),
            short: None,
        }
    }

    /// The line's spans: the mark, a space, then the label and `parts`
    /// separated.
    fn spans(&self, parts: &[Part]) -> Vec<Span<'static>> {
        let separator = || dim(mark::separator());
        let mut spans = vec![self.mark.clone()];
        let mut rest = self.label.iter().chain(parts.iter().map(|part| &part.span));
        if let Some(first) = rest.next() {
            spans.push(dim(" "));
            spans.push(first.clone());
        }
        for span in rest {
            spans.push(separator());
            spans.push(span.clone());
        }
        spans
    }

    fn width(&self, parts: &[Part]) -> u16 {
        self.spans(parts).iter().fold(0, |used, span| {
            used.saturating_add(screen::width(&span.content))
        })
    }
}

/// What the line says at `now` of `retry`, sent at `at`, the most
/// important part first.
fn retry_parts(at: Instant, retry: &Retry, now: Instant) -> Vec<(Place, String)> {
    let left = at.saturating_duration_since(now);
    // A time left reads rounded up, as a countdown does.
    let left = Duration::from_secs(left.as_secs() + u64::from(left.subsec_nanos() > 0));
    let attempt = format!("attempt {} of {MAX_ATTEMPTS}", retry.attempt);
    let mut parts = vec![
        (Place::Cause, retry.cause.in_brief()),
        (Place::Wait, format!("trying again in {}", elapsed(left))),
        (Place::Attempt, attempt),
    ];
    if matches!(retry.cause, ProviderError::Unreachable { .. }) {
        parts.push((Place::Network, "check your network".to_owned()));
    }
    parts
}

/// `spans`, sanitized and cut to the start that fits `width`, as ratatui
/// will draw them.
fn cut(spans: Vec<Span<'static>>, width: u16) -> Line<'static> {
    let mut room = width;
    let mut kept = Vec::with_capacity(spans.len());
    for span in spans {
        let text = row::sanitize(&span.content).into_owned();
        let fitting = screen::fitting_prefix(&text, room);
        room = room.saturating_sub(screen::width(fitting));
        let whole = fitting.len() == text.len();
        kept.push(Span::styled(fitting.to_owned(), span.style));
        if !whole {
            break;
        }
    }
    Line::from(kept)
}

fn dim_style() -> Style {
    theme::style(Role::Dim)
}

fn dim(text: &str) -> Span<'static> {
    Span::styled(text.to_owned(), dim_style())
}

/// A running time: seconds under a minute, then minutes and seconds, then
/// hours and minutes, the smaller unit in two digits: `48s`, `1m 02s`,
/// `1h 05m`.
pub(crate) fn elapsed(time: Duration) -> String {
    let seconds = time.as_secs();
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s:02}s"),
        (h, m, _) => format!("{h}h {m:02}m"),
    }
}

/// The status line's mode when auto runs commands without the sandbox.
pub(crate) const NO_SANDBOX: &str = "auto (no sandbox)";

/// The status line's mode when auto's sandbox has your network.
const NETWORK: &str = "auto (network)";

/// The command-line spelling of each mode, as the status line and notices show it.
pub(crate) const fn mode_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Read => "read",
        PermissionMode::Ask => "ask",
        PermissionMode::Allow => "allow",
        PermissionMode::Auto => "auto",
    }
}

impl Status {
    /// The session's mode, once the records name it.
    pub(crate) const fn mode(&self) -> Option<ModeChoice> {
        self.mode
    }

    /// The session model, as `endpoint/model`, once the records name it;
    /// not a planner's, which only the line shows.
    pub(crate) fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// The session model's effort; `None` for the model's own default.
    pub(crate) const fn effort(&self) -> Option<Effort> {
        self.effort
    }

    /// What `/cost` shows: the amount spent, by model when there were
    /// several, then the tokens and requests behind it.
    pub(crate) fn cost(&self) -> Vec<String> {
        let Usage {
            input,
            output,
            cache_read,
            cache_write,
        } = self.used;
        let total = amount(self.session_price(), self.total(), self.used);
        let mut lines = vec![format!("spent this session: {total}")];
        if self.by_model.len() > 1 {
            let amounts: Vec<String> = self
                .by_model
                .iter()
                .map(|(model, cost, used, _)| amount(self.price(model), *cost, *used))
                .collect();
            let model_width = self
                .by_model
                .iter()
                .map(|(model, ..)| model.len())
                .max()
                .unwrap_or(0);
            let amount_width = amounts.iter().map(String::len).max().unwrap_or(0);
            let rows = self.by_model.iter().zip(&amounts);
            lines.extend(rows.map(|((model, .., requests), amount)| {
                let noun = if *requests == 1 {
                    "request"
                } else {
                    "requests"
                };
                format!("  {model:<model_width$}  {amount:<amount_width$}  {requests} {noun}")
            }));
        }
        lines.push(format!(
            "tokens: {input} input, {output} output, {cache_read} read from cache, {cache_write} written to cache"
        ));
        lines.push(format!("requests: {}", self.requests));
        lines
    }
}

/// How full the window is, in whole percent, rounded up so that a little
/// use never reads as none.
fn context_part(context: ContextUse) -> String {
    let window = u64::from(context.window).max(1);
    let percent = context.tokens.saturating_mul(100).div_ceil(window);
    format!("{percent}% of context")
}

/// The time between two records written `began` and `ended`, in
/// milliseconds since 1970; zero when the clock moved back between them.
pub(crate) fn between(began: Option<u64>, ended: Option<u64>) -> Option<Duration> {
    let (began, ended) = began.zip(ended)?;
    Some(Duration::from_millis(ended.saturating_sub(began)))
}

/// Every token in `usage`, cached ones included.
pub(crate) const fn all_tokens(usage: Usage) -> u64 {
    usage
        .input
        .saturating_add(usage.output)
        .saturating_add(usage.cache_read)
        .saturating_add(usage.cache_write)
}

/// `count` tokens, as the line shows them: `512 tokens`, `48.2k tokens`,
/// `1.3M tokens`.
pub(crate) fn tokens(count: u64) -> String {
    format!("{} tokens", rounded(count))
}

/// What one request took, as the verbose view shows it: its tokens and its
/// cost.
pub(crate) fn request(outcome: &RequestOutcome) -> String {
    let usage = &outcome.usage;
    let cost = outcome
        .cost_usd
        .map_or_else(|| "price unknown".to_owned(), Money::shown);
    [
        "request".to_owned(),
        format!("{} input", rounded(usage.input)),
        format!("{} output", rounded(usage.output)),
        format!(
            "cache {} read, {} written",
            rounded(usage.cache_read),
            rounded(usage.cache_write)
        ),
        cost,
    ]
    .join(mark::separator())
}

/// `count` as it's read at a glance: `512`, `48.2k`, `1.3M`.
fn rounded(count: u64) -> String {
    #[expect(clippy::cast_precision_loss, reason = "shown to one decimal place")]
    let shown = count as f64;
    match count {
        0..1_000 => count.to_string(),
        1_000..1_000_000 => format!("{:.1}k", shown / 1_000.0),
        _ => format!("{:.1}M", shown / 1_000_000.0),
    }
}

/// `count` files changed: `1 file changed`, `5 files changed`.
pub(crate) fn files_changed(count: usize) -> String {
    match count {
        1 => "1 file changed".to_owned(),
        count => format!("{count} files changed"),
    }
}

/// What a model at `price` spent: its tokens when it is on this computer,
/// which spends nothing, and otherwise the amount `spending` says.
pub(crate) fn amount(price: Price, spending: Spending, used: Usage) -> String {
    if price == Price::Local {
        tokens(all_tokens(used))
    } else {
        spent(spending)
    }
}

/// The amount spent, and whether some of it has no price.
pub(crate) fn spent(spent: Spending) -> String {
    match spent {
        Spending {
            unpriced: false,
            usd,
        } => usd.shown(),
        Spending {
            unpriced: true,
            usd,
        } if usd == Money::ZERO => "price unknown".to_owned(),
        Spending {
            unpriced: true,
            usd,
        } => format!("{} + price unknown", usd.shown()),
    }
}

#[cfg(test)]
mod tests;
