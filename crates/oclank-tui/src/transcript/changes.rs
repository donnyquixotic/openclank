//! Tool previews and outcomes, each shown once per operation: an edit's
//! change or a command, then how it ended.

use oclank_core::frontend::Permissions;
use oclank_core::permissions::Decision;
use oclank_core::record::{Op, ToolCall, ToolOutcome, ToolStatus};
use ratatui::style::{Color, Modifier, Style};

use super::{Transcript, error_row, note_row};
use crate::row::Row;

/// The operations whose complete preview and result are shown in the transcript.
const DISPLAYED_TOOLS: [&str; 4] = ["edit", "write", "shell", "todo"];

/// A displayed operation keeps its tool class and whether the preview was already shown.
pub(super) struct Operation {
    shown: bool,
    shell: bool,
}

impl Transcript {
    /// Remembers an operation whose preview is shown when known.
    pub(super) fn tool_call(&mut self, call: &ToolCall) {
        if call.tool == "web_fetch" {
            self.fetches.insert(call.op);
        }
        if DISPLAYED_TOOLS.contains(&call.tool.as_str()) {
            self.operations.insert(
                call.op,
                Operation {
                    shown: false,
                    shell: call.tool == "shell",
                },
            );
        }
    }

    /// Whether this operation's approval is for a fetch.
    pub(crate) fn fetch_prompt(&self, op: Op) -> bool {
        self.fetches.contains(&op)
    }

    /// Whether this operation's approval is for a command rather than an edit.
    pub(crate) fn command_prompt(&self, op: Op) -> bool {
        self.operations
            .get(&op)
            .is_some_and(|operation| operation.shell)
    }

    /// Shows the complete approval or edit display for `op`, once.
    pub(super) fn change(&mut self, op: Op, display: &str) {
        let Some(operation) = self.operations.get_mut(&op) else {
            return;
        };
        if std::mem::replace(&mut operation.shown, true) {
            return;
        }
        let rows = change_rows(display);
        self.end_reply();
        self.finish(rows);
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
        lines.push(crate::command::PERMISSIONS_USAGE.to_owned());
        self.notice(&lines);
    }

    /// Shows the result a displayed operation ended with.
    pub(super) fn tool_outcome(&mut self, outcome: &ToolOutcome) {
        self.fetches.remove(&outcome.op);
        if self.operations.remove(&outcome.op).is_none() {
            return;
        }
        let rows = outcome
            .result
            .split('\n')
            .map(|line| {
                if outcome.status == ToolStatus::Ok {
                    note_row(line)
                } else {
                    error_row(line)
                }
            })
            .collect();
        self.end_reply();
        self.finish(rows);
    }
}

/// A change's display as rows: its header bold, then its diff.
fn change_rows(display: &str) -> Vec<Row> {
    let row = Row::default;
    let mut lines = display.lines();
    let mut rows = Vec::new();
    if let Some(header) = lines.next() {
        let mut row = row();
        row.push(header, Style::new().add_modifier(Modifier::BOLD));
        rows.push(row);
    }
    for line in lines {
        let mut row = row();
        row.push(line, diff_style(line));
        rows.push(row);
    }
    rows
}

/// How a line of a diff is drawn: removed lines red, added lines green,
/// and hunk headers and notes dim.
fn diff_style(line: &str) -> Style {
    if line.starts_with('+') {
        Style::new().fg(Color::Green)
    } else if line.starts_with('-') {
        Style::new().fg(Color::Red)
    } else if line.starts_with("@@") || line.starts_with('\\') || line.starts_with('[') {
        Style::new().add_modifier(Modifier::DIM)
    } else {
        Style::new()
    }
}
