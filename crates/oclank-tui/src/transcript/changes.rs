//! The transcript's entries for edits and writes: the change each would
//! make, shown once, from its prompt or, when the mode allows it, from the
//! display the engine sends before installing it, and the result it ends
//! with.

use oclank_core::record::{Op, Spill, ToolCall, ToolOutcome, ToolStatus};
use ratatui::style::{Color, Modifier, Style};

use super::{Transcript, error_row, note_row};
use crate::row::Row;

/// The tools whose calls change files.
const EDIT_TOOLS: [&str; 2] = ["edit", "write"];

impl Transcript {
    /// Remembers a call of an edit tool, whose change is shown when known.
    pub(super) fn edit_call(&mut self, call: &ToolCall) {
        if EDIT_TOOLS.contains(&call.tool.as_str()) {
            self.edits.insert(call.op, false);
        }
    }

    /// Shows the change `display` of the edit `op`, once.
    pub(super) fn change(&mut self, op: Op, display: &str) {
        let Some(shown) = self.edits.get_mut(&op) else {
            return;
        };
        if std::mem::replace(shown, true) {
            return;
        }
        let rows = self.composed(change_rows(display));
        self.end_reply();
        self.finish(rows);
    }

    /// Shows the result an edit ended with.
    pub(super) fn edit_outcome(&mut self, outcome: &ToolOutcome) {
        if self.edits.remove(&outcome.op).is_none() {
            return;
        }
        let row = match (&outcome.result, outcome.status) {
            (Spill::Inline(text), ToolStatus::Ok) => note_row(text),
            (Spill::Inline(text), _) => error_row(text),
            (Spill::Spilled(_), _) => note_row("The result is stored with the session."),
        };
        let rows = self.composed(vec![row]);
        self.end_reply();
        self.finish(rows);
    }
}

/// A change's display as rows: its header bold, then its diff with removed
/// lines red, added lines green and hunk headers dim.
fn change_rows(display: &str) -> Vec<Row> {
    let mut lines = display.lines();
    let mut rows = Vec::new();
    if let Some(header) = lines.next() {
        let mut row = Row::default();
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
        let mut row = Row::default();
        row.push(line, style);
        rows.push(row);
    }
    rows
}
