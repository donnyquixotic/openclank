//! Tool previews and outcomes, each shown once per operation: an edit's
//! change or a command, then how it ended.

use std::iter;

use openclank_core::frontend::{Permissions, Shown, View, delegation_line};
use openclank_core::permissions::Decision;
use openclank_core::record::{Op, RecordBody, ToolIntent};
use openclank_core::tools::{TodoArgs, TodoStatus};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use super::{Transcript, error_row, note_row, note_style};
use crate::mark::{self, Mark};
use crate::row::Row;
use crate::theme::{self, Role};

/// How many rows of a result show until it's expanded.
const COLLAPSED: usize = 3;

/// A `delegate` call while its agent runs.
pub(super) struct Delegation {
    /// `delegate`, the agent and the first line of the task.
    call: String,
    /// What the agent did last, how many requests it made and what it
    /// spent; `None` before its first.
    progress: Option<String>,
}

impl Delegation {
    pub(super) fn rows(&self) -> Vec<Row> {
        let mut rows = vec![step_row(
            &self.call,
            Style::new().add_modifier(Modifier::BOLD),
        )];
        rows.extend(self.progress.as_deref().map(|progress| {
            let mut row = Row::default();
            row.push(&format!("  └ {progress}"), theme::style(Role::Dim));
            row
        }));
        rows
    }
}

impl Transcript {
    /// Shows a `delegate` call live until its outcome, from its intent.
    pub(super) fn delegation(&mut self, intent: &ToolIntent) {
        if let Some(call) = delegation_line(intent) {
            self.delegations.insert(
                intent.op,
                Delegation {
                    call,
                    progress: None,
                },
            );
        }
    }

    /// Shows `progress` under the running `delegate` call `op`.
    pub(crate) fn delegation_progress(&mut self, op: Op, progress: String) {
        if let Some(delegation) = self.delegations.get_mut(&op) {
            delegation.progress = Some(progress);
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
        let delegation = self.delegations.remove(&op);
        let shown = self.activity.record(body);
        self.shown(
            shown,
            delegation
                .as_ref()
                .map(|delegation| delegation.call.as_str()),
        );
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
            Some(Shown::Result { text, failed }) => {
                rows.extend(text.split('\n').map(|line| {
                    if failed {
                        error_row(line)
                    } else {
                        note_row(line)
                    }
                }));
                // Scrollback can't be redrawn, so a step that failed says so
                // below it.
                if failed {
                    rows.push(marked(Mark::Failed, "failed", Mark::Failed.style()));
                }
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

    /// Shows the working tree's changes `/diff` asked for, each file's
    /// header bold.
    pub(super) fn diff(&mut self, text: &str) {
        let rows = text
            .lines()
            .map(|line| {
                let style = if line.starts_with("diff ") {
                    Style::new().add_modifier(Modifier::BOLD)
                } else {
                    diff_style(line)
                };
                let mut row = Row::default();
                row.push(line, style);
                row
            })
            .collect();
        self.show(rows);
    }

    /// Lists the mode and the rules `/permissions` asked for.
    pub(super) fn permissions(&mut self, permissions: &Permissions) {
        let mut lines = vec![format!(
            "Mode: {}",
            crate::status::mode_name(permissions.mode)
        )];
        lines.extend(permissions.rules.iter().map(|rule| {
            let decision = match rule.decision {
                Decision::Allow => "allow",
                Decision::Ask => "ask",
                Decision::Deny => "deny",
            };
            let source = rule.source.as_deref().unwrap_or("built in");
            format!("  {decision:<5} {}  ({source})", rule.rule)
        }));
        lines.extend(
            permissions
                .problems
                .iter()
                .map(|problem| format!("  ! {problem}")),
        );
        if !permissions.switches.is_empty() {
            // A rule doesn't record who wrote it, so turning a switch off
            // takes out a rule of yours that reads the same.
            lines.push(
                "Autonomy, off by default, written to your own rules.toml; turning one off removes these rules, even ones you'd written yourself:"
                    .to_owned(),
            );
        }
        for &(switch, on) in &permissions.switches {
            let state = if on { "on " } else { "off" };
            let adds: Vec<String> = switch
                .allow()
                .iter()
                .map(|rule| format!("allow `{rule}`"))
                .chain(switch.fetch().iter().map(|host| format!("fetch `{host}`")))
                .collect();
            lines.push(format!(
                "  {state}  {}: {}",
                switch.label(),
                adds.join(", ")
            ));
            lines.push(format!("       {}", switch.warning()));
        }
        lines.push(crate::command::PERMISSIONS_USAGE.to_owned());
        self.notice(&lines);
    }
}

/// A change's display as rows: its header bold, as a step, then its diff.
fn change_rows(display: &str) -> Vec<Row> {
    let mut lines = display.lines();
    let mut rows = Vec::new();
    if let Some(header) = lines.next() {
        rows.push(step_row(header, Style::new().add_modifier(Modifier::BOLD)));
    }
    for line in lines {
        let mut row = Row::default();
        row.push(line, diff_style(line));
        rows.push(row);
    }
    rows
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
