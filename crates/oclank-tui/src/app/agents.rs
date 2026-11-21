//! The delegated agents' events. An agent's requests count with the
//! session's, its approvals open as the session's do, one at a time in the
//! order asked, and its errors show, each naming it; the rest shows only as
//! progress under its `delegate` call: what it did last, how many requests
//! it made and what it spent. A background agent goes by its label, and a
//! line says when it ends.

use std::collections::HashMap;

use oclank_core::frontend::{Event, EventKind};
use oclank_core::record::{
    AgentEnding, AgentReport, ApplyFailed, Delegated, Op, RecordBody, SessionId, Spending,
    ToolIntent,
};
use oclank_core::tools::WebFetchArgs;
use serde_json::Value;

use super::{App, Picking, kind};
use crate::picker::Picker;
use crate::prompt::Prompt;
use crate::row::Row;
use crate::status;
use crate::transcript::Transcript;
use oclank_core::frontend::Command;
use ratatui::crossterm::event::KeyCode;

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
    /// Whether its work was applied (`true`) or discarded.
    settled: Option<bool>,
}

impl Agent {
    /// What the `delegate` call shows of it.
    fn progress(&self) -> String {
        let steps = match self.steps {
            1 => "1 step".to_owned(),
            steps => format!("{steps} steps"),
        };
        self.latest
            .iter()
            .cloned()
            .chain([steps, status::spent(self.spent)])
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

impl App {
    /// Remembers the agent a `delegate` call started.
    pub(super) fn delegated(&mut self, delegated: &Delegated) {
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
            },
        );
        if delegated.label.is_some() {
            self.background.push(delegated.child);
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
                    tool.is_some_and(|tool| tool.starts_with(oclank_core::tools::mcp::PREFIX)),
                );
                asked = Some(
                    Prompt::new(requested.op, kind)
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
        self.refresh_tasks();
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

    /// Shows the line a background agent's report ends it with.
    pub(super) fn reported(&mut self, report: &AgentReport) {
        let how = ended(report.ending);
        let changed = match report.files.len() {
            0 => String::new(),
            1 => " · 1 file changed · /tasks to apply".to_owned(),
            count => format!(" · {count} files changed · /tasks to apply"),
        };
        let line = match self.agents.get_mut(&report.child) {
            Some(agent) => {
                agent.ending = Some(report.ending);
                agent.changed = report.files.len();
                format!("{} {how} · {}{changed}", report.label, agent.progress())
            }
            None => format!("{} {how}{changed}", report.label),
        };
        self.transcript.notice(&[line]);
        self.refresh_tasks();
    }

    /// Opens `/tasks`: each background agent of the session, with its
    /// task and how far it got.
    pub(super) fn open_tasks(&mut self) {
        match Picker::new("Background agents:", self.task_rows(), 0) {
            Some(picker) => {
                let picker = picker
                    .with_keys("↑↓ to move, Enter to open, x to stop, X to stop all, a to apply, d to discard, Esc to close");
                self.picker = Some((picker, Picking::Tasks));
            }
            None => self
                .transcript
                .notice(&["No agent has run in the background in this session."]),
        }
    }

    /// Shows the agents as they are now in `/tasks`, if it's open.
    fn refresh_tasks(&mut self) {
        if matches!(self.picker, Some((_, Picking::Tasks))) {
            let rows = self.task_rows();
            if let Some((picker, _)) = &mut self.picker {
                picker.set_items(rows);
            }
        }
    }

    /// One row of `/tasks` for each background agent, in the order they
    /// started.
    fn task_rows(&self) -> Vec<String> {
        self.background
            .iter()
            .filter_map(|child| self.agents.get(child))
            .map(|agent| {
                let state = match agent.ending {
                    None => agent.progress(),
                    Some(ending) => format!("{} · {}", ended(ending), agent.progress()),
                };
                let work = match (agent.settled, agent.changed) {
                    (Some(true), _) => " · applied".to_owned(),
                    (Some(false), _) => " · discarded".to_owned(),
                    (None, 0) => String::new(),
                    (None, 1) => " · 1 file changed".to_owned(),
                    (None, count) => format!(" · {count} files changed"),
                };
                format!("{}  {}  {state}{work}", agent.name, agent.task)
            })
            .collect()
    }

    /// Stops every background agent for `all`, and otherwise the one at
    /// `index` of `/tasks`, if it still runs.
    pub(super) fn stop_agents(&self, all: bool, index: usize) -> Option<Command> {
        if all {
            return Some(Command::StopAgents);
        }
        let child = *self.background.get(index)?;
        self.agents
            .get(&child)
            .is_some_and(|agent| agent.ending.is_none())
            .then_some(Command::StopAgent(child))
    }

    /// Whether `code` is a key of `/tasks`'s own, while it's open.
    pub(super) const fn is_tasks_key(&self, code: KeyCode) -> bool {
        matches!(self.picker, Some((_, Picking::Tasks)))
            && matches!(code, KeyCode::Char('x' | 'X' | 'a' | 'd'))
    }

    /// What a key of `/tasks`'s own does: `x` and `X` stop, `a` applies
    /// and `d` asks to discard.
    pub(super) fn tasks_key(&mut self, code: KeyCode) -> Option<Command> {
        let selected = self.picker.as_ref()?.0.selected();
        self.picker = None;
        match code {
            KeyCode::Char('a') => self.apply_agent(selected),
            KeyCode::Char('d') => {
                self.ask_discard(selected);
                None
            }
            KeyCode::Char(typed) => self.stop_agents(typed == 'X', selected),
            _ => None,
        }
    }

    /// The background agent at `index` of `/tasks`, if it is a writer that
    /// ended with work in its checkout that's still there.
    fn with_work(&self, index: usize) -> Option<(SessionId, &Agent)> {
        let child = *self.background.get(index)?;
        let agent = self.agents.get(&child)?;
        (agent.ending.is_some() && agent.changed > 0 && agent.settled.is_none())
            .then_some((child, agent))
    }

    /// Applies the work of the writer at `index` of `/tasks`.
    pub(super) fn apply_agent(&self, index: usize) -> Option<Command> {
        self.with_work(index)
            .map(|(child, _)| Command::ApplyAgent(child))
    }

    /// Asks before discarding the work of the writer at `index` of
    /// `/tasks`.
    pub(super) fn ask_discard(&mut self, index: usize) {
        let Some((child, agent)) = self.with_work(index) else {
            return;
        };
        let heading = format!("Discard {}'s checkout and its changes?", agent.name);
        let choices = vec!["Yes, discard them".to_owned(), "No".to_owned()];
        self.picker =
            Picker::new(&heading, choices, 1).map(|picker| (picker, Picking::Discard(child)));
    }

    /// Notes that an apply of the writer `child`'s work, `files` of it,
    /// began: it lands when its turn ends, unless it fails first.
    pub(super) fn applying(&mut self, child: SessionId, files: usize) {
        if let Some(agent) = self.agents.get_mut(&child) {
            agent.settled = Some(true);
            self.applying = Some((child, files));
        }
    }

    /// Notes that an apply failed: put back in full, the work can be
    /// applied or discarded again.
    pub(super) fn apply_failed(&mut self, failed: &ApplyFailed) {
        self.applying = None;
        if failed.unrestored.is_empty()
            && let Some(agent) = self.agents.get_mut(&failed.child)
        {
            agent.settled = None;
        }
        self.refresh_tasks();
    }

    /// Says that the apply under way landed, once its turn ended.
    pub(super) fn apply_landed(&mut self) {
        let Some((child, files)) = self.applying.take() else {
            return;
        };
        let Some(agent) = self.agents.get(&child) else {
            return;
        };
        let files = if files == 1 {
            "1 file".to_owned()
        } else {
            format!("{files} files")
        };
        let line = format!(
            "Applied {}'s changes to your folder: {files} · /undo takes them back",
            agent.name
        );
        self.transcript.notice(&[line]);
        self.refresh_tasks();
    }

    /// Notes that the writer `child`'s work was discarded.
    pub(super) fn discarded(&mut self, child: SessionId) {
        let Some(agent) = self.agents.get_mut(&child) else {
            return;
        };
        agent.settled = Some(false);
        let line = format!("Discarded {}'s checkout and its changes", agent.name);
        self.transcript.notice(&[line]);
        self.refresh_tasks();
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
    /// Opens the thread of the background agent at `index` of `/tasks`.
    pub(super) fn open_task(&mut self, index: usize) {
        if let Some(&child) = self.background.get(index) {
            self.viewing = Some(child);
        }
    }

    /// Opens the thread of the background agent `child`.
    pub(super) fn open_thread(&mut self, child: SessionId) {
        if self
            .agents
            .get(&child)
            .is_some_and(|agent| agent.thread.is_some())
        {
            self.viewing = Some(child);
        }
    }

    /// The thread open, as the live area shows it: a line naming the agent
    /// and the keys, then its text and calls; `None` when none is open.
    pub(super) fn thread_units(&self) -> Option<Vec<Vec<Row>>> {
        let agent = self.agents.get(&self.viewing?)?;
        let state = match agent.ending {
            None => agent.progress(),
            Some(ending) => format!("{} · {}", ended(ending), agent.progress()),
        };
        let head = Row::plain(&format!(
            "{} · {} · {state} · Esc returns, Ctrl-C stops it",
            agent.name, agent.task
        ));
        let mut units = vec![vec![head]];
        units.extend(agent.thread.as_ref()?.units());
        Some(units)
    }

    /// The line saying how many background agents run, if any do.
    pub(super) fn running_line(&self) -> Option<Vec<Row>> {
        let running = self
            .background
            .iter()
            .filter_map(|child| self.agents.get(child))
            .filter(|agent| agent.ending.is_none())
            .count();
        let line = match running {
            0 => return None,
            1 => "1 agent running · /tasks".to_owned(),
            running => format!("{running} agents running · /tasks"),
        };
        Some(vec![Row::plain(&line)])
    }

    /// The background agent whose thread is open, if any.
    pub(super) const fn viewing(&self) -> Option<SessionId> {
        self.viewing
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
