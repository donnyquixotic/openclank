//! The delegated agents' events. An agent's requests count with the
//! session's, its approvals open as the session's do, one at a time in the
//! order asked, and its errors show, each naming it; the rest shows only as
//! progress under its `delegate` call: what it did last, how many requests
//! it made and what it spent. A background agent goes by its label, and a
//! line says when it ends.

use std::collections::HashMap;
use std::mem;
use std::time::{Duration, Instant};

use openclank_core::frontend::{Command, Event, EventKind, PromptAnswer};
use openclank_core::record::{
    AgentEnding, AgentReport, Delegated, Op, RecordBody, SessionId, Spending, ToolIntent, Undone,
};
use openclank_core::tools::WebFetchArgs;
use serde_json::Value;

use super::background_commands::Task;
use super::tasks::TaskRow;
use super::{App, Open, Picking, kind};
use crate::mark::{self, Mark};
use crate::picker::Picker;
use crate::prompt::Prompt;
use crate::row::Row;
use crate::status;
use crate::transcript::Transcript;

/// What became of a writer's work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Settled {
    /// Applied to your folder in this turn.
    Applied(u32),
    Discarded,
    /// Applied, then taken back by `/undo`.
    Undone,
}

/// A delegated agent, as its session's records show it so far.
pub(super) struct Agent {
    /// Its label in the background, and otherwise its name.
    name: String,
    /// The `delegate` call it runs for.
    call: Op,
    /// Its model requests so far.
    steps: u32,
    spent: Spending,
    /// What its last call does.
    latest: Option<String>,
    /// The tool each of its calls names, which decides a prompt's kind.
    tools: HashMap<Op, String>,
    /// The first line of its task.
    task: String,
    /// How it ended, once its report came.
    ending: Option<AgentEnding>,
    /// The model of its request in flight.
    requesting: Option<String>,
    /// Its thread, for one in the background: its text and calls as they
    /// happen, which `/tasks` or its approval opens.
    thread: Option<Transcript>,
    /// For a writer that ended, how many files its checkout changed.
    changed: usize,
    /// What became of its work, once applied or discarded.
    settled: Option<Settled>,
    /// When it started, as the interface saw it; `None` from a resumed
    /// session's history.
    started: Option<Instant>,
    /// When it started, in milliseconds since 1970, as its record says.
    began: Option<u64>,
    /// How long it ran, from its records; `None` for one interrupted,
    /// whose end is written on resume.
    took: Option<Duration>,
}

impl Agent {
    /// Its label in the background, and otherwise its name.
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// Whether it is a writer that ended with work in its checkout that's
    /// still there.
    const fn has_work(&self) -> bool {
        self.ending.is_some() && self.changed > 0 && self.settled.is_none()
    }

    /// What the `delegate` call shows of it.
    fn progress(&self) -> String {
        self.latest
            .iter()
            .cloned()
            .chain([steps(self.steps), status::spent(self.spent)])
            .collect::<Vec<_>>()
            .join(mark::separator())
    }
}

impl App {
    /// Remembers the agent a `delegate` call started, its record written at
    /// `written`, and `at` now when it happens live.
    pub(super) fn delegated(
        &mut self,
        delegated: &Delegated,
        written: Option<u64>,
        at: Option<Instant>,
    ) {
        self.agents.insert(
            delegated.child,
            Agent {
                name: delegated
                    .label
                    .clone()
                    .unwrap_or_else(|| delegated.agent.clone()),
                call: delegated.op,
                steps: 0,
                spent: Spending::default(),
                latest: None,
                tools: HashMap::new(),
                task: String::new(),
                ending: None,
                requesting: None,
                thread: delegated.label.is_some().then(|| self.transcript.alike()),
                changed: 0,
                settled: None,
                started: at,
                began: written,
                took: None,
            },
        );
        if delegated.label.is_some() {
            self.background.push(Task::Agent(delegated.child));
        }
    }

    /// Takes in `event` when it is a delegated agent's, and says whether
    /// it was.
    pub(super) fn agent_event(&mut self, event: &Event) -> bool {
        let Some(agent) = self.agents.get_mut(&event.session) else {
            return false;
        };
        if let Some(thread) = &mut agent.thread {
            thread.apply(event);
        }
        // Its text, meter and allowed changes show only in its thread.
        let EventKind::Record(appended) = &event.kind else {
            return true;
        };
        let body = &appended.record.body;
        self.agent_record(event.session, body);
        let Some(agent) = self.agents.get(&event.session) else {
            return true;
        };
        let mut asked = None;
        let mut answered = None;
        match body {
            RecordBody::Error(error) => {
                self.transcript
                    .agent_error(&format!("{}: {}", agent.name, error.message));
            }
            RecordBody::ApprovalRequested(requested) => {
                let tool = agent.tools.get(&requested.op).map(String::as_str);
                let kind = kind(
                    requested,
                    tool == Some("shell"),
                    tool == Some(WebFetchArgs::NAME),
                    tool.is_some_and(|tool| tool.starts_with(openclank_core::tools::mcp::PREFIX)),
                );
                asked = Some(
                    Prompt::new(requested.op, kind)
                        .for_call(requested.call)
                        .asked_by(event.session, agent.name.clone())
                        .showing(&requested.display),
                );
            }
            RecordBody::ApprovalAnswered(done) => answered = Some(Some(done.op)),
            RecordBody::TurnFinished(_) => answered = Some(None),
            _ => {}
        }
        let progress = agent.progress();
        let call = agent.call;
        self.transcript.delegation_progress(call, progress);
        if let Some(prompt) = asked {
            self.ask(prompt);
        }
        if let Some(op) = answered {
            self.close_prompt(Some(event.session), op);
        }
        true
    }

    /// Takes one record of the agent `session` into what is known of it, as
    /// it happens or from a resumed session's history: its requests count
    /// with the session's, and its mode is the session's unless it runs in
    /// the background.
    pub(super) fn agent_record(&mut self, session: SessionId, body: &RecordBody) {
        let Some(agent) = self.agents.get_mut(&session) else {
            return;
        };
        match body {
            RecordBody::RequestStarted(started) => {
                if started.attempt == 1 {
                    agent.steps += 1;
                }
                agent.requesting = Some(format!("{}/{}", started.endpoint, started.model));
            }
            RecordBody::RequestOutcome(outcome) => {
                agent.spent = agent
                    .spent
                    .checked_add(outcome.cost_usd)
                    .unwrap_or(agent.spent);
                self.status.agent_request(agent.requesting.clone(), outcome);
            }
            RecordBody::Mode(_) if agent.thread.is_none() => self.status.record(body),
            RecordBody::ToolCall(call) => {
                agent.tools.insert(call.op, call.tool.clone());
            }
            RecordBody::ToolIntent(intent) => agent.latest = Some(step(intent)),
            RecordBody::UserInput(input) if agent.task.is_empty() => {
                input
                    .text
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .clone_into(&mut agent.task);
            }
            _ => {}
        }
    }

    /// Shows the line a background agent's report ends it with, the report
    /// written at `written`.
    pub(super) fn reported(&mut self, report: &AgentReport, written: Option<u64>) {
        let sep = mark::separator();
        let how = ended(report.ending);
        let changed = match report.files.len() {
            0 => String::new(),
            count => format!("{sep}{}{sep}/tasks to apply", status::files_changed(count)),
        };
        let line = match self.agents.get_mut(&report.child) {
            Some(agent) => {
                agent.ending = Some(report.ending);
                agent.took = status::between(agent.began, written)
                    .filter(|_| report.ending != AgentEnding::Interrupted);
                agent.changed = report.files.len();
                format!("{} {how}{sep}{}{changed}", report.label, agent.progress())
            }
            None => format!("{} {how}{changed}", report.label),
        };
        self.transcript.notice(&[line]);
    }

    /// The row of `/tasks` for the background agent `child` at `now`: the
    /// work it left for you, or else what it does or how it ended, with its
    /// steps, time and cost. An agent that asks shows as running, since its
    /// approval stands in `/tasks`' place until it's answered.
    pub(super) fn agent_task(&self, child: SessionId, now: Instant) -> Option<TaskRow> {
        let sep = mark::separator();
        let agent = self.agents.get(&child)?;
        let time = match agent.ending {
            None => agent
                .started
                .map(|started| now.saturating_duration_since(started)),
            Some(_) => agent.took,
        }
        .map(status::elapsed);
        let counts = [
            Some(steps(agent.steps)),
            time,
            Some(status::spent(agent.spent)),
        ];
        // What it does or how it ended, then its steps, time and cost.
        let after = |first: Option<String>| {
            first
                .into_iter()
                .chain(counts.iter().flatten().cloned())
                .collect::<Vec<_>>()
                .join(sep)
        };
        let (mark, state) = match agent.ending {
            None => (Mark::Working, after(agent.latest.clone())),
            Some(ending) if agent.has_work() => (
                Mark::NeedsYou,
                format!(
                    "needs you{sep}{}{sep}{}",
                    ended(ending),
                    status::files_changed(agent.changed)
                ),
            ),
            Some(ending) => {
                let settled = match agent.settled {
                    Some(Settled::Applied(_)) => format!("{sep}applied"),
                    Some(Settled::Discarded) => format!("{sep}discarded"),
                    Some(Settled::Undone) => format!("{sep}applied, then undone"),
                    None => String::new(),
                };
                (
                    ending_mark(ending),
                    format!("{}{settled}", after(Some(ended(ending).to_owned()))),
                )
            }
        };
        Some(TaskRow {
            mark,
            name: agent.name.clone(),
            work: agent.task.clone(),
            state,
        })
    }

    /// Whether the agent `child` still runs.
    pub(super) fn agent_runs(&self, child: SessionId) -> bool {
        self.agents
            .get(&child)
            .is_some_and(|agent| agent.ending.is_none())
    }

    /// How many background agents run now.
    pub(super) fn agents_running(&self) -> usize {
        self.background_agents()
            .filter(|agent| agent.ending.is_none())
            .count()
    }

    /// When the longest-running background agent started, if one runs.
    pub(super) fn agents_since(&self) -> Option<Instant> {
        self.background_agents()
            .filter(|agent| agent.ending.is_none())
            .filter_map(|agent| agent.started)
            .min()
    }

    fn background_agents(&self) -> impl Iterator<Item = &Agent> {
        self.background.iter().filter_map(|task| match task {
            Task::Agent(child) => self.agents.get(child),
            Task::Command(..) => None,
        })
    }

    /// How many writers ended with work in their checkouts that's still
    /// there.
    pub(super) fn unapplied(&self) -> usize {
        self.agents
            .values()
            .filter(|agent| agent.has_work())
            .count()
    }

    /// The agent `child`, if it is a writer that ended with work in its
    /// checkout that's still there.
    pub(super) fn with_work(&self, child: SessionId) -> Option<&Agent> {
        self.agents.get(&child).filter(|agent| agent.has_work())
    }

    /// Asks before discarding the work of the writer `child`.
    pub(super) fn ask_discard(&mut self, child: SessionId) {
        let Some(agent) = self.with_work(child) else {
            return;
        };
        let heading = format!("Discard {}'s checkout and its changes?", agent.name);
        let choices = vec!["Yes, discard them".to_owned(), "No".to_owned()];
        self.picker = Picker::new(&heading, choices, 1)
            .map(|picker| Open::Picker(picker, Picking::Discard(child)));
    }

    /// Notes that the writer `child`'s work landed in your folder, `files`
    /// of it.
    pub(super) fn applied(&mut self, child: SessionId, files: usize) {
        let sep = mark::separator();
        let Some(agent) = self.agents.get_mut(&child) else {
            return;
        };
        agent.settled = Some(Settled::Applied(self.status.last_turn()));
        let files = if files == 1 {
            "1 file".to_owned()
        } else {
            format!("{files} files")
        };
        let line = format!(
            "Applied {}'s changes to your folder: {files}{sep}/undo takes them back",
            agent.name
        );
        self.transcript.notice(&[line]);
    }

    /// Notes that `/undo` took back the turn `undone` names, and with it
    /// the work of each writer applied in it.
    pub(super) fn undone_apply(&mut self, undone: &Undone) {
        if !undone.failed.is_empty() {
            return;
        }
        for agent in self.agents.values_mut() {
            if agent.settled == Some(Settled::Applied(undone.turn)) {
                agent.settled = Some(Settled::Undone);
            }
        }
    }

    /// Notes that the writer `child`'s work was discarded.
    pub(super) fn discarded(&mut self, child: SessionId) {
        let Some(agent) = self.agents.get_mut(&child) else {
            return;
        };
        agent.settled = Some(Settled::Discarded);
        let line = format!("Discarded {}'s checkout and its changes", agent.name);
        self.transcript.notice(&[line]);
    }

    /// Opens `prompt`, or queues it behind the one open: approvals open one
    /// at a time, in the order they're asked.
    pub(super) fn ask(&mut self, prompt: Prompt) {
        if self.prompt.is_some() {
            self.waiting.push_back(prompt);
        } else {
            self.open(prompt);
        }
    }

    /// Opens the next approval waiting, if any.
    pub(super) fn open_next(&mut self) {
        self.prompt = None;
        if let Some(next) = self.waiting.pop_front() {
            self.open(next);
        }
    }

    /// Shows what `prompt`'s call will do, then its question.
    fn open(&mut self, prompt: Prompt) {
        self.transcript.approval(prompt.display());
        self.prompt = Some(prompt);
    }

    /// Answers yes to each waiting request for the same call as the open
    /// one, offering the same rules, as its "don't ask again" asks.
    pub(super) fn settle_waiting(&mut self) {
        let Some(open) = &self.prompt else {
            return;
        };
        let (same, other) = mem::take(&mut self.waiting)
            .into_iter()
            .partition(|waiting| waiting.asks_as(open));
        self.waiting = other;
        self.settled
            .extend(same.iter().map(|prompt: &Prompt| Command::Answer {
                session: prompt.agent_session(),
                op: prompt.op(),
                answer: PromptAnswer::Yes,
            }));
    }

    /// The answers "don't ask again" settled since the last call, to send
    /// after its own.
    pub fn take_settled(&mut self) -> Vec<Command> {
        mem::take(&mut self.settled)
    }

    /// Closes the prompt for `op`, or every prompt for `None`, that the
    /// session `session` asked (`None` for the session's own), whether open
    /// or waiting, and opens the next one waiting.
    pub(super) fn close_prompt(&mut self, session: Option<SessionId>, op: Option<Op>) {
        let asked = |prompt: &Prompt| {
            prompt.agent_session() == session && op.is_none_or(|op| prompt.op() == op)
        };
        self.waiting.retain(|prompt| !asked(prompt));
        if self.prompt.as_ref().is_some_and(asked) {
            self.open_next();
        }
    }
}

/// What a call does, in a line: a command as written, and otherwise the
/// tool and what it works on.
fn step(intent: &ToolIntent) -> String {
    let arg = |key| intent.args.get(key).and_then(Value::as_str);
    let line = |text: &str| text.lines().next().unwrap_or_default().to_owned();
    if let Some(command) = arg("command") {
        return line(command);
    }
    match ["path", "pattern", "url"].into_iter().find_map(arg) {
        Some(what) => format!("{} {}", intent.tool, line(what)),
        None => intent.tool.clone(),
    }
}

impl App {
    /// Opens the thread of the background agent `child`.
    pub(super) fn open_thread(&mut self, child: SessionId) {
        if self
            .agents
            .get(&child)
            .is_some_and(|agent| agent.thread.is_some())
        {
            self.viewing = Some(Task::Agent(child));
        }
    }

    /// The thread or the command's output open, as the live area shows it:
    /// its heading, then the rest; `None` when none is open.
    pub(super) fn thread_units(&self) -> Option<Vec<Vec<Row>>> {
        let (head, body) = self.thread_parts()?;
        let mut units = vec![vec![Row::plain(&head)]];
        units.extend(body);
        Some(units)
    }

    /// The heading of the thread or the command's output open, and the rest.
    pub(super) fn thread_parts(&self) -> Option<(String, Vec<Vec<Row>>)> {
        let (name, state, about, body) = match self.viewing? {
            Task::Agent(child) => self.agent_thread(child)?,
            Task::Command(session, op) => self.command_view((session, op))?,
        };
        let sep = mark::separator();
        // The keys first, so a narrow line cuts what can run long instead.
        let head = format!("Esc returns, Ctrl-C stops it{sep}{name}{sep}{state}{sep}{about}");
        Some((head, body))
    }

    /// The thread of the agent `child`: its name, state and task, then its
    /// text and calls.
    fn agent_thread(&self, child: SessionId) -> Option<(String, String, String, Vec<Vec<Row>>)> {
        let sep = mark::separator();
        let agent = self.agents.get(&child)?;
        let state = match agent.ending {
            None => agent.progress(),
            Some(ending) => format!("{}{sep}{}", ended(ending), agent.progress()),
        };
        let units = agent.thread.as_ref()?.units();
        Some((agent.name.clone(), state, agent.task.clone(), units))
    }

    /// Shows long output whole in the conversation and every agent's thread
    /// while `searched`, and keeps it whole in the open thread or the
    /// conversation, as `kept_in_thread` says, once a search there kept it.
    pub(super) fn show_whole(&mut self, searched: bool, kept_in_thread: Option<bool>) {
        let open = match self.viewing {
            Some(Task::Agent(child)) => Some(child),
            _ => None,
        };
        self.transcript
            .set_searched(searched, kept_in_thread == Some(false));
        for (child, agent) in &mut self.agents {
            if let Some(thread) = &mut agent.thread {
                let kept = kept_in_thread == Some(true) && open == Some(*child);
                thread.set_searched(searched, kept);
            }
        }
    }

    /// Shows the open agent's thread's collapsed output whole, or collapsed
    /// again, as Ctrl+O does in the conversation.
    pub(super) fn toggle_thread_expanded(&mut self) {
        if let Some(Task::Agent(child)) = self.viewing
            && let Some(thread) = self
                .agents
                .get_mut(&child)
                .and_then(|agent| agent.thread.as_mut())
        {
            thread.toggle_expanded();
        }
    }

    /// The background agent's thread or command's output open, if any.
    pub(super) const fn viewing(&self) -> Option<Task> {
        self.viewing
    }
}

/// `count` steps.
fn steps(count: u32) -> String {
    match count {
        1 => "1 step".to_owned(),
        count => format!("{count} steps"),
    }
}

/// The mark of an agent that ended so.
const fn ending_mark(ending: AgentEnding) -> Mark {
    match ending {
        AgentEnding::Finished => Mark::Finished,
        AgentEnding::Failed => Mark::Failed,
        AgentEnding::Stopped | AgentEnding::Interrupted => Mark::Stopped,
    }
}

/// How an agent that ended so is described.
const fn ended(ending: AgentEnding) -> &'static str {
    match ending {
        AgentEnding::Finished => "finished",
        AgentEnding::Failed => "failed",
        AgentEnding::Stopped => "stopped",
        AgentEnding::Interrupted => "interrupted",
    }
}
