//! Tool previews and outcomes, each shown once per operation: an edit's
//! change or a command, then how it ended.

use std::iter;

use openclank_core::frontend::{Shown, View, delegation, delegation_line};
use openclank_core::record::{Delegated, Op, RecordBody, ToolIntent};
use openclank_core::tools::{TodoArgs, TodoStatus};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use super::{Transcript, error_row, note_row, note_style};
use crate::mark::{self, Mark};
use crate::row::Row;
use crate::screen;
use crate::theme::{self, Role};

/// How many rows of a result show until it's expanded.
const COLLAPSED: usize = 3;

/// The cells a call's line fits in, one row of 80 columns after its mark:
/// a delegation's outside the verbose view, and a failed call's.
const CALL_CELLS: u16 = 78;

/// A `delegate` call until its outcome.
pub(super) struct Delegation {
    /// The agent, by its label once it started.
    agent: String,
    /// The first line of its task.
    task: String,
}

impl Delegation {
    /// Its line, cut to one row unless `view` is verbose.
    fn call(&self, view: View) -> String {
        let line = delegation_line(&self.agent, &self.task);
        if view == View::Verbose {
            line
        } else {
            screen::cut(&line, CALL_CELLS)
        }
    }

    pub(super) fn rows(&self, view: View) -> Vec<Row> {
        vec![step_row(
            &self.call(view),
            Style::new().add_modifier(Modifier::BOLD),
        )]
    }
}

impl Transcript {
    /// Shows a `delegate` call live until its outcome, from its intent.
    pub(super) fn delegation(&mut self, intent: &ToolIntent) {
        if let Some((agent, task)) = delegation(intent) {
            let delegation = Delegation {
                agent: agent.to_owned(),
                task: task.to_owned(),
            };
            self.delegations.insert(intent.op, delegation);
        }
    }

    /// Names a delegation's agent by its label once it started.
    pub(super) fn delegated(&mut self, delegated: &Delegated) {
        if let Some(delegation) = self.delegations.get_mut(&delegated.op)
            && let Some(label) = &delegated.label
        {
            label.clone_into(&mut delegation.agent);
        }
    }

    /// Shows what an approval's call will do, as its question opens.
    pub(crate) fn approval(&mut self, display: &str) {
        let rows = change_rows(display);
        self.end_reply();
        self.finish(rows);
    }

    /// Shows an error a delegated agent's session recorded, `message`
    /// naming the agent.
    pub(crate) fn agent_error(&mut self, message: &str) {
        self.show(vec![error_row(message)]);
    }

    /// Whether this operation's approval is for a fetch.
    pub(crate) fn fetch_prompt(&self, op: Op) -> bool {
        self.activity.is_fetch(op)
    }

    /// Whether this operation's approval is for an MCP server's tool.
    pub(crate) fn mcp_prompt(&self, op: Op) -> bool {
        self.activity.is_mcp(op)
    }

    /// Whether this operation's approval is for a command rather than an edit.
    pub(crate) fn command_prompt(&self, op: Op) -> bool {
        self.activity.is_command(op)
    }

    /// Shows what the view shows of a change allowed without a prompt, the
    /// todo list with each step's mark.
    pub(super) fn change(&mut self, op: Op, display: &str) {
        let todo = self.activity.is_todo(op);
        match self.activity.change(op, display) {
            Some(Shown::Display(_)) if todo => {
                if let Some(rows) = self.todo.as_ref().map(todo_rows) {
                    self.end_reply();
                    self.finish(rows);
                }
            }
            shown => self.shown(shown, None),
        }
    }

    /// Shows what the view shows of a tool call's record.
    pub(super) fn show_activity(&mut self, body: &RecordBody) {
        let shown = self.activity.record(body);
        self.shown(shown, None);
    }

    /// Shows how a call ended, after a delegation's call line.
    pub(super) fn tool_outcome(&mut self, op: Op, body: &RecordBody) {
        let call = self
            .delegations
            .remove(&op)
            .map(|delegation| delegation.call(self.activity.view()));
        let shown = self.activity.record(body);
        self.shown(shown, call.as_deref());
    }

    /// Finishes `shown`'s rows after a bold `call` line, if any. Outside
    /// the verbose view, a result longer than [`COLLAPSED`] rows and the
    /// line saying so shows only those, until Ctrl+O expands it.
    fn shown(&mut self, shown: Option<Shown>, call: Option<&str>) {
        let mut rows: Vec<Row> = call
            .iter()
            .map(|call| step_row(call, Style::new().add_modifier(Modifier::BOLD)))
            .collect();
        let lead = rows.len();
        match shown {
            Some(Shown::Display(display)) => rows.extend(change_rows(&display)),
            Some(Shown::Line(line)) => rows.push(step_row(&line, note_style())),
            Some(Shown::Result(text)) => rows.extend(result_lines(&text).map(note_row)),
            Some(Shown::Failed {
                text,
                call,
                refused,
            }) => {
                rows.extend(result_lines(&text).map(error_row));
                // Scrollback can't be redrawn, so a step that failed says so
                // below it.
                let how = if refused { " refused" } else { " failed" };
                let room = CALL_CELLS.saturating_sub(screen::width(how));
                let ended = format!("{}{how}", screen::cut(&call, room));
                rows.push(marked(Mark::Failed, &ended, Mark::Failed.style()));
            }
            None => {}
        }
        if rows.is_empty() {
            return;
        }
        self.end_reply();
        let hidden = rows.len().saturating_sub(lead + COLLAPSED);
        if hidden > 1 && self.activity.view() != View::Verbose {
            let mut collapsed = rows[..lead + COLLAPSED].to_vec();
            let more = format!("{} +{hidden} lines (ctrl+o to expand)", mark::ellipsis());
            collapsed.push(note_row(&more));
            self.finish_collapsed(rows, collapsed);
        } else {
            self.finish(rows);
        }
    }
}

/// A result's lines, without the empty one after its last line ends.
pub(super) fn result_lines(text: &str) -> impl Iterator<Item = &str> {
    text.strip_suffix('\n').unwrap_or(text).split('\n')
}

/// A line of a diff, drawn as [`diff_style`] says, wrapped lines hung one
/// cell in, under the text rather than its `+` or `-`.
pub(crate) fn diff_row(line: &str) -> Row {
    let mut row = Row::new(Vec::new(), vec![Span::raw(" ")]);
    row.push(line, diff_style(line));
    row
}

/// A change's display as rows: its header bold, as a step, then its diff.
fn change_rows(display: &str) -> Vec<Row> {
    let mut lines = display.lines();
    let header = lines
        .next()
        .map(|header| step_row(header, Style::new().add_modifier(Modifier::BOLD)));
    header.into_iter().chain(lines.map(diff_row)).collect()
}

/// The todo list under its bold heading, each step marked.
fn todo_rows(list: &TodoArgs) -> Vec<Row> {
    let mut heading = Row::default();
    heading.push("Todo", Style::new().add_modifier(Modifier::BOLD));
    let steps = list
        .steps()
        .iter()
        .map(|(text, status)| todo_step("", text, *status, Mark::Working.style()));
    iter::once(heading).chain(steps).collect()
}

/// A todo step's row after `indent`: its mark, the step in progress's in
/// `working`, then its text. The step in progress also says so, so it
/// differs from a finished one without color.
pub(crate) fn todo_step(indent: &str, text: &str, status: TodoStatus, working: Style) -> Row {
    let (mark, style, text) = match status {
        TodoStatus::Done => (Mark::Finished, Style::new(), text.to_owned()),
        TodoStatus::InProgress => (
            Mark::Working,
            Style::new(),
            format!("{text}{}working", mark::separator()),
        ),
        TodoStatus::Pending => (Mark::Waiting, Mark::Waiting.style(), text.to_owned()),
    };
    let mark_style = if mark == Mark::Working {
        working
    } else {
        mark.style()
    };
    let lead = vec![
        Span::raw(indent.to_owned()),
        Span::styled(format!("{} ", mark.glyph()), mark_style),
    ];
    let mut row = Row::new(lead, vec![Span::raw(format!("{indent}  "))]);
    row.push(&text, style);
    row
}

/// A step's row: ●, uncolored, then `text` in `style`.
fn step_row(text: &str, style: Style) -> Row {
    marked(Mark::Step, text, style)
}

/// `text` in `style` after `mark`, wrapped lines hung under the text.
fn marked(mark: Mark, text: &str, style: Style) -> Row {
    let mut row = Row::new(mark.lead(), vec![Span::raw("  ")]);
    row.push(text, style);
    row
}

/// How a line of a diff is drawn: removed lines red, added lines green,
/// and hunk headers and notes dim.
fn diff_style(line: &str) -> Style {
    if line.starts_with('+') {
        theme::style(Role::Added)
    } else if line.starts_with('-') {
        theme::style(Role::Removed)
    } else if line.starts_with("@@") || line.starts_with('\\') || line.starts_with('[') {
        theme::style(Role::Dim)
    } else {
        Style::new()
    }
}
