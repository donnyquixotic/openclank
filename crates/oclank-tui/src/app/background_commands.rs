//! The background commands of the session and its agents, as their records
//! and output show them. Each is listed in `/tasks` beside the agents, Enter
//! shows its output as it arrives, and a line says when one of the
//! session's own ends.

use oclank_core::frontend::{Command, Event, EventKind};
use oclank_core::record::{
    BackgroundCommandEnded, CommandEnding, Exit, Op, RecordBody, SessionId, ToolStatus,
};
use serde_json::Value;

use super::App;
use crate::row::Row;

/// At most this many of a command's last lines show in its view.
const SHOWN_LINES: usize = 200;

/// About this much of a command's last output is kept, which holds more
/// than its view shows.
const KEPT_BYTES: usize = 64 * 1024;

/// A row of `/tasks`: a background agent, or a background command by the
/// session that started it and its `shell` call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Task {
    Agent(SessionId),
    Command(SessionId, Op),
}

impl Task {
    /// What stops it.
    pub(super) const fn stop(self) -> Command {
        match self {
            Self::Agent(child) => Command::StopAgent(child),
            Self::Command(session, op) => Command::StopCommand {
                session: Some(session),
                op,
            },
        }
    }
}

/// A background command.
pub(super) struct BackgroundCommand {
    /// `command-<op>`, after its agent's name for an agent's.
    name: String,
    /// The first line of the command.
    command: String,
    /// The last part of what it printed so far.
    output: String,
    /// How it ended, once its end came.
    ending: Option<String>,
}

impl App {
    /// Takes in one record of `session` about its background commands, as
    /// it happens or from a resumed session's history: a `shell` call with
    /// `background` whose outcome says it started, and each end.
    pub(super) fn command_record(&mut self, session: SessionId, body: &RecordBody) {
        match body {
            RecordBody::ToolIntent(intent)
                if intent.tool == "shell"
                    && intent.args.get("background") == Some(&true.into()) =>
            {
                let command = intent.args.get("command").and_then(Value::as_str);
                let first = command.and_then(|command| command.lines().next());
                self.starting
                    .insert((session, intent.op), first.unwrap_or_default().to_owned());
            }
            RecordBody::ToolOutcome(outcome) => {
                let Some(command) = self.starting.remove(&(session, outcome.op)) else {
                    return;
                };
                if outcome.status != ToolStatus::Ok {
                    return;
                }
                let name = match self.agents.get(&session) {
                    Some(agent) => format!("{}'s command-{}", agent.name(), outcome.op),
                    None => format!("command-{}", outcome.op),
                };
                let started = BackgroundCommand {
                    name,
                    command,
                    output: String::new(),
                    ending: None,
                };
                self.commands.insert((session, outcome.op), started);
                self.background.push(Task::Command(session, outcome.op));
            }
            RecordBody::BackgroundCommandEnded(ended) => self.command_ended(session, ended),
            _ => return,
        }
        self.refresh_tasks();
    }

    /// Notes how the background command of `ended` ended, with a line for
    /// one of the session's own.
    fn command_ended(&mut self, session: SessionId, ended: &BackgroundCommandEnded) {
        let own = !self.agents.contains_key(&session);
        let Some(command) = self.commands.get_mut(&(session, ended.op)) else {
            return;
        };
        let how = match (ended.ending, ended.exit) {
            (CommandEnding::Exited, Some(Exit::Code(code))) => format!("exited ({code})"),
            (CommandEnding::Exited, Some(Exit::Signal(signal))) => {
                format!("exited (signal {signal})")
            }
            (CommandEnding::Exited, None) => "failed".to_owned(),
            (CommandEnding::Stopped, _) => "stopped".to_owned(),
            (CommandEnding::Interrupted, _) => "interrupted · may still be running".to_owned(),
        };
        if own {
            self.transcript.notice(&[format!("{} {how}", command.name)]);
        }
        command.ending = Some(how);
    }

    /// Takes in what a background command printed, from `event`; whether it
    /// was such output.
    pub(super) fn command_output(&mut self, event: &Event) -> bool {
        let EventKind::CommandOutput { op, text } = &event.kind else {
            return false;
        };
        if let Some(command) = self.commands.get_mut(&(event.session, *op)) {
            command.output.push_str(text);
            let excess = command.output.len().saturating_sub(KEPT_BYTES);
            let cut = command.output.ceil_char_boundary(excess);
            command.output.drain(..cut);
            self.refresh_tasks();
        }
        true
    }

    /// Marks each background command a resumed session's history leaves
    /// without an end as interrupted: nothing runs it now.
    pub(super) fn commands_interrupted(&mut self) {
        for command in self.commands.values_mut() {
            command
                .ending
                .get_or_insert_with(|| "interrupted · may still be running".to_owned());
        }
    }

    /// The row of `/tasks` for the command `key`.
    pub(super) fn command_row(&self, key: (SessionId, Op)) -> Option<String> {
        let command = self.commands.get(&key)?;
        let state = command.ending.clone().unwrap_or_else(|| {
            match command
                .output
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
            {
                Some(last) => format!("running · {}", last.trim()),
                None => "running".to_owned(),
            }
        });
        Some(format!("{}  {}  {state}", command.name, command.command))
    }

    /// Whether the command `key` still runs.
    pub(super) fn command_runs(&self, key: (SessionId, Op)) -> bool {
        self.commands
            .get(&key)
            .is_some_and(|command| command.ending.is_none())
    }

    /// How many background commands run now.
    pub(super) fn commands_running(&self) -> usize {
        self.commands
            .values()
            .filter(|command| command.ending.is_none())
            .count()
    }

    /// The command `key`'s view: a line naming it and the keys, then its
    /// last lines of output.
    pub(super) fn command_units(&self, key: (SessionId, Op)) -> Option<Vec<Vec<Row>>> {
        let command = self.commands.get(&key)?;
        let state = command.ending.as_deref().unwrap_or("running");
        let head = Row::plain(&format!(
            "{} · {} · {state} · Esc returns, Ctrl-C stops it",
            command.name, command.command
        ));
        let lines: Vec<&str> = command.output.lines().collect();
        let shown = lines[lines.len().saturating_sub(SHOWN_LINES)..]
            .iter()
            .map(|line| Row::plain(line))
            .collect();
        Some(vec![vec![head], shown])
    }
}
