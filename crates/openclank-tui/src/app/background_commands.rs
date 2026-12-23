//! The background commands of the session and its agents, as their records
//! and output show them. Each is listed in `/tasks` beside the agents, Enter
//! shows its output as it arrives, and a line says when one of the
//! session's own ends.

use std::time::{Duration, Instant};

use openclank_core::frontend::{Command, Event, EventKind};
use openclank_core::record::{
    BackgroundCommandEnded, CommandEnding, Exit, Op, Record, RecordBody, SessionId,
};

use super::App;
use super::tasks::{Counts, TaskRow};
use crate::mark::{self, Mark};
use crate::row::Row;
use crate::status;
use crate::transcript;

/// About this much of a command's last output is kept, all of which its
/// view shows.
const KEPT_BYTES: usize = 64 * 1024;

/// What an interrupted command's outcome is followed by: nothing saw its
/// end.
const MAY_RUN: &str = "may still be running";

/// A row of `/tasks`: a background agent, or a background command by the
/// session that started it and its `shell` call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Task {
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
    /// How many lines of what it printed went before `output`.
    dropped_lines: usize,
    /// How it ended, once its end came.
    ending: Option<Ended>,
    /// When it started, as the interface saw it; `None` from a resumed
    /// session's history.
    started: Option<Instant>,
    /// When it started, in milliseconds since 1970, as its record says.
    began: Option<u64>,
}

/// How a background command ended.
#[derive(Clone, Copy)]
struct Ended {
    ending: CommandEnding,
    /// Its exit, for one that exited.
    exit: Option<Exit>,
    /// How long it ran, from its records; `None` for one interrupted,
    /// whose end is written on resume.
    took: Option<Duration>,
}

impl Ended {
    /// How it's described: its outcome, and what else is known of one
    /// interrupted.
    fn how(self) -> String {
        match self.ending {
            CommandEnding::Interrupted => {
                format!("{}{}{MAY_RUN}", self.outcome(), mark::separator())
            }
            CommandEnding::Exited | CommandEnding::Stopped => self.outcome(),
        }
    }

    fn outcome(self) -> String {
        match (self.ending, self.exit) {
            (CommandEnding::Exited, Some(Exit::Code(0))) => "finished".to_owned(),
            (CommandEnding::Exited, Some(Exit::Code(code))) => format!("failed (exit {code})"),
            (CommandEnding::Exited, Some(Exit::Signal(signal))) => {
                format!("failed (signal {signal})")
            }
            (CommandEnding::Exited, None) => "failed".to_owned(),
            (CommandEnding::Stopped, _) => "stopped".to_owned(),
            (CommandEnding::Interrupted, _) => "interrupted".to_owned(),
        }
    }

    /// Finished for an exit of 0, failed for another, and otherwise
    /// stopped.
    const fn mark(self) -> Mark {
        match (self.ending, self.exit) {
            (CommandEnding::Exited, Some(Exit::Code(0))) => Mark::Finished,
            (CommandEnding::Exited, _) => Mark::Failed,
            (CommandEnding::Stopped | CommandEnding::Interrupted, _) => Mark::Stopped,
        }
    }
}

impl App {
    /// Takes in one record of `session` about its background commands, as
    /// it happens, `at` now, or from a resumed session's history: each
    /// start and each end.
    pub(super) fn command_record(
        &mut self,
        session: SessionId,
        record: &Record,
        at: Option<Instant>,
    ) {
        match &record.body {
            RecordBody::ToolIntent(intent) => {
                let Some(command) = intent.background_command() else {
                    return;
                };
                let name = match self.agents.get(&session) {
                    Some(agent) => format!("{}'s command-{}", agent.name(), intent.op),
                    None => format!("command-{}", intent.op),
                };
                let started = BackgroundCommand {
                    name,
                    command: command.lines().next().unwrap_or_default().to_owned(),
                    output: String::new(),
                    dropped_lines: 0,
                    ending: None,
                    started: at,
                    began: record.millis(),
                };
                self.commands.insert((session, intent.op), started);
                self.background.push(Task::Command(session, intent.op));
            }
            RecordBody::BackgroundCommandEnded(ended) => {
                self.command_ended(session, ended, record.millis());
            }
            _ => {}
        }
    }

    /// Notes how the background command of `ended` ended, its record
    /// written at `written`, with a line for one of the session's own.
    fn command_ended(
        &mut self,
        session: SessionId,
        ended: &BackgroundCommandEnded,
        written: Option<u64>,
    ) {
        let own = !self.agents.contains_key(&session);
        let Some(command) = self.commands.get_mut(&(session, ended.op)) else {
            return;
        };
        let took = status::between(command.began, written)
            .filter(|_| ended.ending != CommandEnding::Interrupted);
        let ended = Ended {
            ending: ended.ending,
            exit: ended.exit,
            took,
        };
        let said = format!("{} {}", command.name, ended.how());
        if own && ended.ending == CommandEnding::Interrupted {
            self.transcript.notice(&[said]);
        } else if own {
            let took = took
                .map(|took| format!("{}{}", mark::separator(), status::elapsed(took)))
                .unwrap_or_default();
            let row = transcript::ended_row(ended.mark(), &said, &command.command, &took);
            self.transcript.show(vec![row]);
        }
        command.ending = Some(ended);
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
            // Whole lines only, so the lines kept keep their places.
            let from = command.output.ceil_char_boundary(excess);
            let line_end = command.output[from..].find('\n').map(|at| from + at + 1);
            let cut = if excess == 0 {
                0
            } else {
                line_end.unwrap_or(command.output.len())
            };
            command.dropped_lines += command.output.drain(..cut).filter(|&c| c == '\n').count();
        }
        true
    }

    /// Marks each background command a resumed session's history leaves
    /// without an end as interrupted: nothing runs it now.
    pub(super) fn commands_interrupted(&mut self) {
        for command in self.commands.values_mut() {
            command.ending.get_or_insert(Ended {
                ending: CommandEnding::Interrupted,
                exit: None,
                took: None,
            });
        }
    }

    /// The row of `/tasks` for the command `key` at `now`: running, with its
    /// time and its last line of output, or how it ended and its time.
    pub(super) fn command_task(&self, key: (SessionId, Op), now: Instant) -> Option<TaskRow> {
        let sep = mark::separator();
        let command = self.commands.get(&key)?;
        let time = match command.ending {
            None => command
                .started
                .map(|started| now.saturating_duration_since(started)),
            Some(ended) => ended.took,
        }
        .map(status::elapsed);
        let (mark, state, time) = match command.ending {
            None => {
                let running =
                    time.map_or_else(|| "running".to_owned(), |time| format!("running {time}"));
                let last = command
                    .output
                    .lines()
                    .rev()
                    .find(|line| !line.trim().is_empty());
                let state = match last {
                    Some(last) => format!("{running}{sep}{}", last.trim()),
                    None => running,
                };
                (Mark::Working, state, None)
            }
            Some(ended) => {
                let interrupted = ended.ending == CommandEnding::Interrupted;
                let time = time.or_else(|| interrupted.then(|| MAY_RUN.to_owned()));
                (ended.mark(), ended.outcome(), time)
            }
        };
        Some(TaskRow {
            mark,
            name: command.name.clone(),
            work: command.command.clone(),
            state,
            counts: Counts {
                time,
                ..Counts::default()
            },
        })
    }

    /// Whether the command `key` still runs.
    pub(super) fn command_runs(&self, key: (SessionId, Op)) -> bool {
        self.commands
            .get(&key)
            .is_some_and(|command| command.ending.is_none())
    }

    /// When the longest-running background command started, if one runs.
    pub(super) fn commands_since(&self) -> Option<Instant> {
        self.commands
            .values()
            .filter(|command| command.ending.is_none())
            .filter_map(|command| command.started)
            .min()
    }

    /// How many background commands run now.
    pub(super) fn commands_running(&self) -> usize {
        self.commands
            .values()
            .filter(|command| command.ending.is_none())
            .count()
    }

    /// How many lines the command output open has dropped from its front;
    /// none for anything else.
    pub(super) fn dropped_lines(&self) -> usize {
        match self.viewing {
            Some(Task::Command(session, op)) => self
                .commands
                .get(&(session, op))
                .map_or(0, |command| command.dropped_lines),
            Some(Task::Agent(_)) | None => 0,
        }
    }

    /// The command `key`'s view: its name, state and command line, then the
    /// output it keeps.
    pub(super) fn command_view(
        &self,
        key: (SessionId, Op),
    ) -> Option<(String, String, String, Vec<Vec<Row>>)> {
        let command = self.commands.get(&key)?;
        let state = command
            .ending
            .map_or_else(|| "running".to_owned(), Ended::how);
        let shown = command.output.lines().map(Row::plain).collect();
        Some((
            command.name.clone(),
            state,
            command.command.clone(),
            vec![shown],
        ))
    }
}
