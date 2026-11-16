//! Tool previews and outcomes are displayed once per operation. A command's complete
//! display keeps its operation identity through final wrapping so approval can depend on
//! the actual rendered result.

use oclank_core::frontend::ShellPromptId;
use oclank_core::record::{Op, Origin, Spill, ToolCall, ToolOutcome, ToolStatus};
use ratatui::style::{Color, Modifier, Style};

use super::{Transcript, error_row, note_row};
use crate::row::Row;

/// The operations whose complete preview and result are shown in the transcript.
const DISPLAYED_TOOLS: [&str; 3] = ["edit", "write", "shell"];

/// A displayed operation keeps its tool class and whether the preview was already shown.
pub(super) struct Operation {
    shown: bool,
    shell: bool,
}

impl Transcript {
    /// Each rule preview or returned command is a fresh literal consent unit.
    pub(super) fn shell_preview(&mut self, id: ShellPromptId, display: &str) {
        self.end_reply();
        self.finish_unit(change_rows(display, true), Some(id));
    }

    /// Remembers an operation whose preview is shown when known.
    pub(super) fn tool_call(&mut self, call: &ToolCall) {
        let internal = matches!(call.origin, Origin::Engine(_));
        if internal || DISPLAYED_TOOLS.contains(&call.tool.as_str()) {
            self.operations.insert(
                call.op,
                Operation {
                    shown: internal,
                    shell: call.tool == "shell",
                },
            );
            if internal {
                self.end_reply();
                self.finish(vec![note_row("OpenClank internal Git check")]);
            }
        }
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
        let command = operation.shell.then_some(ShellPromptId::initial(op));
        let rows = change_rows(display, command.is_some());
        // Command consent must retain the final fit's withholding result.
        let rows = if command.is_some() {
            rows
        } else {
            self.composed(rows)
        };
        self.end_reply();
        self.finish_unit(rows, command);
    }

    /// Shows the result a displayed operation ended with.
    pub(super) fn tool_outcome(&mut self, outcome: &ToolOutcome) {
        if self.operations.remove(&outcome.op).is_none() {
            return;
        }
        let rows = match (&outcome.result, outcome.status) {
            (Spill::Inline(text), status) => text
                .split('\n')
                .map(|line| {
                    if status == ToolStatus::Ok {
                        note_row(line)
                    } else {
                        error_row(line)
                    }
                })
                .collect(),
            (Spill::Spilled(_), _) => vec![note_row("The result is stored with the session.")],
        };
        let rows = self.composed(rows);
        self.end_reply();
        self.finish(rows);
    }
}

/// A change's display as rows: its header bold, then its diff with removed
/// lines red, added lines green and hunk headers dim.
fn change_rows(display: &str, literal: bool) -> Vec<Row> {
    let row = || {
        if literal {
            Row::literal()
        } else {
            Row::default()
        }
    };
    let mut lines = display.lines();
    let mut rows = Vec::new();
    if let Some(header) = lines.next() {
        let mut row = row();
        row.push(header, Style::new().add_modifier(Modifier::BOLD));
        rows.push(row);
    }
    for line in lines {
        let style = if line.starts_with('+') {
            Style::new().fg(Color::Green)
        } else if line.starts_with('-') {
            Style::new().fg(Color::Red)
        } else if line.starts_with("@@") || line.starts_with('\\') || line.starts_with('[') {
            Style::new().add_modifier(Modifier::DIM)
        } else {
            Style::new()
        };
        let mut row = row();
        row.push(line, style);
        rows.push(row);
    }
    rows
}
