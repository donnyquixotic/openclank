//! `/tasks` and the activity line above the input. `/tasks` lists the
//! background agents and commands, what needs you first, then what runs,
//! then what ended, each with its mark and time, then the todo list; its
//! keys act on the selected task, which keeps its place as the list
//! reorders. The activity line counts the same while anything needs you,
//! runs in the background or is left to do.

use std::time::Instant;

use openclank_core::frontend::Command;
use openclank_core::tools::{TodoArgs, TodoStatus};
use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use super::App;
use super::background_commands::Task;
use crate::mark::{self, Mark};
use crate::row::{self, Row};
use crate::screen;
use crate::theme::{self, Role};
use crate::transcript::todo_step;

/// The cells before a task's name: the selector and the mark.
const LEAD: u16 = 4;

/// The cells between a task's columns.
const GAP: &str = "  ";

/// What the activity line ends with, at the right edge.
const HINT: &str = "ctrl+t tasks";

/// One row of `/tasks`, before its columns are laid out.
pub(super) struct TaskRow {
    /// Also which part of the list it goes in: needs you, running, or
    /// ended.
    pub(super) mark: Mark,
    pub(super) name: String,
    /// Its task, or its command's first line.
    pub(super) work: String,
    /// What it does, cut to fit before `counts`, or how it ended, which is
    /// never cut.
    pub(super) state: String,
    pub(super) counts: Counts,
}

impl TaskRow {
    /// Whether it ended, so its state says how.
    const fn ended(&self) -> bool {
        part(self.mark) == ENDED
    }

    /// Where it stands, in `width` cells: its state, then the counts that
    /// fit, beside the state for a task that ended and else beside none.
    fn standing(&self, width: u16) -> String {
        let sep = mark::separator();
        let beside = |text: &str| width.saturating_sub(screen::width(text) + screen::width(sep));
        let (state, counts) = if self.ended() {
            let counts = self.counts.within(beside(&self.state));
            (self.state.clone(), counts)
        } else {
            let counts = self.counts.within(width);
            let room = if counts.is_empty() {
                width
            } else {
                beside(&counts)
            };
            (screen::cut(&self.state, room), counts)
        };
        [state, counts]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(sep)
    }
}

/// What a task has used so far, or by its end.
#[derive(Clone, Default)]
pub(super) struct Counts {
    pub(super) steps: Option<String>,
    /// How long it has run or took; for a command that runs, in its state.
    pub(super) time: Option<String>,
    pub(super) cost: Option<String>,
}

impl Counts {
    /// Those there are, separated.
    pub(super) fn joined(&self) -> String {
        [&self.steps, &self.time, &self.cost]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(mark::separator())
    }

    /// Those that fit `width` cells: the steps go first, then the cost.
    fn within(&self, width: u16) -> String {
        let fits = |counts: &Self| screen::width(&counts.joined()) <= width;
        let mut counts = self.clone();
        if !fits(&counts) {
            counts.steps = None;
        }
        if !fits(&counts) {
            counts.cost = None;
        }
        if !fits(&counts) {
            counts.time = None;
        }
        counts.joined()
    }
}

/// `/tasks` while it's open.
pub(super) struct Tasks {
    /// The task its keys act on; `None` while none has started.
    selected: Option<Task>,
}

impl App {
    /// Opens `/tasks` with its first task selected in place of a list open
    /// that isn't a question, or says there's nothing to list.
    pub(super) fn open_tasks(&mut self) {
        if self.background.is_empty() && self.transcript.todo().is_none() {
            self.transcript
                .notice(&["Nothing has run in the background in this session."]);
            return;
        }
        let selected = self
            .task_order(Instant::now())
            .first()
            .map(|(task, _)| *task);
        // Keys go to `/tasks` first, so a `/` menu left open would show
        // while they went to the list hidden under it.
        self.menu.close();
        if self.question().is_none() {
            self.picker = None;
        }
        self.tasks = Some(Tasks { selected });
    }

    /// How many things need you: the approval open and those waiting behind
    /// it. One your typing holds back, with none open, doesn't yet.
    pub(super) fn needs_you(&self) -> usize {
        if self.prompt.is_some() {
            1 + self.waiting.len()
        } else {
            0
        }
    }

    /// Each background agent and command with its row at `now`: what needs
    /// you first, then what runs, then what ended, each part's agents
    /// before its commands, in the order they started.
    fn task_order(&self, now: Instant) -> Vec<(Task, TaskRow)> {
        let mut order: Vec<(Task, TaskRow)> = self
            .background
            .iter()
            .filter_map(|&task| {
                let row = match task {
                    Task::Agent(child) => self.agent_task(child, now),
                    Task::Command(session, op) => self.command_task((session, op), now),
                };
                row.map(|row| (task, row))
            })
            .collect();
        order.sort_by_key(|(task, row)| (part(row.mark), matches!(task, Task::Command(..))));
        order
    }

    /// `/tasks` at `width` and `now`, if it's open, after a blank row: the
    /// tasks in columns, whose widths the names, the work and how each task
    /// ended set, then the todo list and the keys.
    pub(super) fn tasks_rows(&self, width: u16, now: Instant) -> Option<Vec<Row>> {
        let selected = self.tasks.as_ref()?.selected;
        let working = mark::working_at(self.running_time(now).unwrap_or_default());
        let order = self.task_order(now);
        let widest = |cells: fn(&TaskRow) -> &str| {
            order
                .iter()
                .map(|(_, entry)| screen::width(&row::sanitize(cells(entry))))
                .max()
                .unwrap_or(0)
        };
        let name_width = widest(|row| &row.name);
        let gaps = 2 * screen::width(GAP);
        let room = width.saturating_sub(LEAD + name_width + gaps);
        // How a task ended is told whole, whatever its work then loses.
        let outcome = widest(|row| if row.ended() { &row.state } else { "" });
        let work_width = widest(|row| &row.work)
            .min(room / 3)
            .min(room.saturating_sub(outcome));
        let state_width = room - work_width;
        let mut rows = vec![Row::default()];
        if !order.is_empty() {
            rows.push(Row::plain("In the background:"));
        }
        for (task, row) in &order {
            let chosen = selected == Some(*task);
            let widths = (name_width, work_width, state_width);
            rows.push(task_line(row, chosen, widths, working));
        }
        if let Some(todo) = self.transcript.todo() {
            rows.push(Row::plain(&format!("Todo {}", done_of(todo))));
            rows.extend(
                todo.steps()
                    .iter()
                    .map(|(text, status)| todo_step("  ", text, *status, working)),
            );
        }
        let arrows = format!("{} move", mark::arrows());
        let keys = if order.is_empty() {
            vec!["Esc close"]
        } else {
            vec![
                arrows.as_str(),
                "Enter open",
                "x stop",
                "X stop the agents",
                "Esc close",
            ]
        };
        rows.extend(keys_rows(&keys, width));
        Some(rows)
    }

    /// What a key does while `/tasks` is open: the arrows move, Enter
    /// opens the selected task, `x` stops it and `X` stops the agents, each
    /// closing the list, as Esc does.
    pub(super) fn tasks_key(&mut self, code: KeyCode) -> Option<Command> {
        let selected = self.tasks.as_ref()?.selected;
        if let Some(moved) = self.moved(selected, code) {
            self.tasks = Some(Tasks {
                selected: Some(moved),
            });
            return None;
        }
        if matches!(
            code,
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('x' | 'X')
        ) {
            self.tasks = None;
        }
        match (code, selected?) {
            (KeyCode::Char('X'), _) => Some(Command::StopAgents),
            (KeyCode::Enter, task) => {
                self.viewing = Some(task);
                None
            }
            (KeyCode::Char('x'), task) => self.task_runs(task).then(|| task.stop()),
            _ => None,
        }
    }

    /// The task an arrow key moves the selection to, among the tasks in
    /// their order now; `None` for another key, or with no task.
    fn moved(&self, selected: Option<Task>, code: KeyCode) -> Option<Task> {
        let order: Vec<Task> = self
            .task_order(Instant::now())
            .into_iter()
            .map(|(task, _)| task)
            .collect();
        let last = order.len().checked_sub(1)?;
        let at = selected
            .and_then(|selected| order.iter().position(|&task| task == selected))
            .unwrap_or(0);
        let to = match code {
            KeyCode::Up => at.saturating_sub(1),
            KeyCode::Down => (at + 1).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            _ => return None,
        };
        order.get(to).copied()
    }

    /// Whether `task` still runs.
    pub(super) fn task_runs(&self, task: Task) -> bool {
        match task {
            Task::Agent(child) => self.agent_runs(child),
            Task::Command(session, op) => self.command_runs((session, op)),
        }
    }

    /// The line above the input at `width` and `now` while something needs
    /// you that isn't on screen, a todo step is left or a background agent
    /// or command runs: how many need you, which is never left out, the
    /// todo list's steps done, the agents and commands running, each kept
    /// if it fits, and, when `/tasks` has something to list, the key that
    /// opens it at the right edge. Its mark is still while the status
    /// line's moves, so only one of them moves.
    pub(super) fn activity_line(&self, width: u16, now: Instant) -> Option<Row> {
        // The open approval is on screen already.
        let needs_you = self
            .needs_you()
            .saturating_sub(usize::from(self.prompt.is_some()));
        let todo = self.transcript.todo().filter(|todo| {
            todo.steps()
                .iter()
                .any(|(_, status)| *status != TodoStatus::Done)
        });
        let agents = self.agents_running();
        let commands = self.commands_running();
        let running = agents + commands > 0;
        if needs_you == 0 && todo.is_none() && !running {
            return None;
        }
        let status_moves = self.working() && self.prompt.is_none();
        let lead = match needs_you {
            0 if status_moves => Span::styled(Mark::Step.glyph(), Mark::Step.style()),
            0 if running || self.working() => Span::styled(
                Mark::Working.glyph(),
                mark::working_at(self.running_time(now).unwrap_or_default()),
            ),
            0 => Span::styled(Mark::Waiting.glyph(), Mark::Waiting.style()),
            _ => Span::styled(Mark::NeedsYou.glyph(), Mark::NeedsYou.style()),
        };
        let sep = mark::separator();
        let needs = (needs_you > 0).then(|| format!("needs you {needs_you}"));
        let lead_width = screen::width(&lead.content) + 1;
        let mut text = needs.clone().unwrap_or_default();
        let rest = [
            todo.map(|todo| format!("todo {}", done_of(todo))),
            counted(agents, "agent"),
            counted(commands, "command"),
        ];
        for part in rest.into_iter().flatten() {
            let tried = if text.is_empty() {
                part
            } else {
                format!("{text}{sep}{part}")
            };
            if lead_width + screen::width(&tried) <= width {
                text = tried;
            }
        }
        let room = width.saturating_sub(lead_width + screen::width(&text));
        let mut line = Row::new(vec![lead, Span::raw(" ")], Vec::new());
        let plain = match &needs {
            Some(needs) => {
                line.push(needs, Mark::NeedsYou.style());
                &text[needs.len()..]
            }
            None => &text,
        };
        line.push(plain, Style::new());
        let hint = screen::width(HINT);
        let listed = !self.background.is_empty() || self.transcript.todo().is_some();
        // Ctrl+T opens nothing under a question.
        if listed && self.question().is_none() && room >= hint + screen::width(GAP) {
            line.push(&" ".repeat(usize::from(room - hint)), Style::new());
            line.push(HINT, theme::style(Role::Dim));
        }
        Some(line)
    }
}

/// One task's row: the selector if `chosen`, its mark, the working one's
/// in `working`, then its name and its work padded to their columns, and
/// where it stands, each cut to its width.
fn task_line(row: &TaskRow, chosen: bool, widths: (u16, u16, u16), working: Style) -> Row {
    let (name, work, state) = widths;
    let selector = if chosen { mark::selector() } else { "  " };
    let style = match row.mark {
        Mark::Working => working,
        other => other.style(),
    };
    let lead = vec![
        Span::raw(selector),
        Span::styled(format!("{} ", row.mark.glyph()), style),
    ];
    let mut line = Row::new(lead, vec![Span::raw("    ")]);
    let text = format!(
        "{}{GAP}{}{GAP}{}",
        pad(&row.name, name),
        pad(&screen::cut(&row.work, work), work),
        row.standing(state),
    );
    let text_style = if chosen {
        Style::new().add_modifier(Modifier::BOLD)
    } else {
        Style::new()
    };
    line.push(&text, text_style);
    line
}

/// The last part of `/tasks`: what ended.
const ENDED: u8 = 2;

/// Which part of `/tasks` a row with `mark` goes in, in order.
const fn part(mark: Mark) -> u8 {
    match mark {
        Mark::NeedsYou => 0,
        Mark::Working => 1,
        Mark::Waiting | Mark::Finished | Mark::Failed | Mark::Stopped | Mark::Step => ENDED,
    }
}

/// The todo list's steps done, of all of them: `2/5`.
fn done_of(todo: &TodoArgs) -> String {
    let steps = todo.steps();
    let done = steps
        .iter()
        .filter(|(_, status)| *status == TodoStatus::Done)
        .count();
    format!("{done}/{}", steps.len())
}

/// `count` of `one`, plural past one; `None` for none.
pub(super) fn counted(count: usize, one: &str) -> Option<String> {
    match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        count => Some(format!("{count} {one}s")),
    }
}

/// `keys` separated, dim, a row wrapping only between two keys.
fn keys_rows(keys: &[&str], width: u16) -> Vec<Row> {
    let sep = mark::separator();
    let mut lines: Vec<String> = Vec::new();
    for key in keys {
        match lines.last_mut() {
            Some(line)
                if screen::width(line) + screen::width(sep) + screen::width(key) <= width =>
            {
                line.push_str(sep);
                line.push_str(key);
            }
            _ => lines.push((*key).to_owned()),
        }
    }
    lines
        .iter()
        .map(|line| {
            let mut row = Row::default();
            row.push(line, theme::style(Role::Dim));
            row
        })
        .collect()
}

/// `text` sanitized and padded with spaces to `cells`.
fn pad(text: &str, cells: u16) -> String {
    let text = row::sanitize(text);
    let room = cells.saturating_sub(screen::width(&text));
    format!("{text}{}", " ".repeat(usize::from(room)))
}
