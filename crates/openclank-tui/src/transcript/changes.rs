//! Tool previews and outcomes, each shown once per operation: an edit's
//! change or a command, then how it ended.

use std::borrow::Cow;
use std::iter;

use openclank_core::frontend::{Shown, View, delegation, delegation_line};
use openclank_core::record::{Delegated, Op, RecordBody, ToolIntent};
use openclank_core::tools::{TodoArgs, TodoStatus};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use super::{Transcript, error_row, note_row, note_style};
use crate::mark::{self, Mark};
use crate::row::{self, Row};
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
            Some(Shown::Line(line)) => rows.push(heading_row(&line, note_style())),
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

/// A diff's lines as rows, drawn as [`diff_style`] says, each hunk as
/// [`hunk_rows`] lays it out.
pub(crate) fn diff_rows<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<Row> {
    let lines: Vec<Cow<'a, str>> = lines.map(row::sanitize).collect();
    lines
        .chunk_by(|_, next| !next.starts_with("@@"))
        .flat_map(hunk_rows)
        .collect()
}

/// The most cells before a diff's sign, so a narrow screen, such as a
/// phone's, keeps room for the code after it.
const SIGN_CELLS: usize = 16;

/// A hunk's rows, its code where it is: each `+` and `-` in one column, one
/// cell left of its least indented change where there's room, at most
/// [`SIGN_CELLS`] in, and wrapped lines hung one cell past that column.
/// Without color the signs keep the first column, where they can't read as
/// the code's own, such as a YAML list's `-`.
fn hunk_rows(hunk: &[Cow<'_, str>]) -> Vec<Row> {
    // Tabs are spaces by now, so a space is a cell.
    let indent = |code: &str| code.len() - code.trim_start_matches(' ').len();
    let least = hunk
        .iter()
        .filter_map(|line| line.strip_prefix(['+', '-']))
        .filter(|code| !code.trim().is_empty())
        .map(indent)
        .min()
        .unwrap_or(0);
    let column = if mark::colored() {
        least.saturating_sub(1).min(SIGN_CELLS)
    } else {
        0
    };
    let hang = if column == 0 { 1 } else { column + 2 };
    hunk.iter()
        .map(|line| {
            let mut row = Row::new(Vec::new(), vec![Span::raw(" ".repeat(hang))]);
            let style = diff_style(line);
            match line.split_at_checked(1) {
                Some((sign @ ("+" | "-"), code)) if column > 0 => {
                    let code = &code[indent(code).min(column)..];
                    row.push(&format!("{:column$}{sign}{code}", ""), style);
                }
                _ => row.push(line, style),
            }
            row
        })
        .collect()
}

/// A call's display as rows: its heading bold, as a step, then an edit's
/// or a write's diff, or any other call's lines as they are.
fn change_rows(display: &str) -> Vec<Row> {
    let mut lines = display.lines();
    let Some(heading) = lines.next() else {
        return Vec::new();
    };
    let heading_row = heading_row(heading, Style::new().add_modifier(Modifier::BOLD));
    let rest = if is_change(heading) {
        diff_rows(lines)
    } else {
        lines.map(Row::plain).collect()
    };
    iter::once(heading_row).chain(rest).collect()
}

/// `text` in `style` as the pieces it's drawn in: where it ends in a
/// change's counts, `+N -M` after a space or an opening parenthesis and
/// before any closing one, `+N` takes the added color and ` -M` the removed
/// one, over `style`.
pub(crate) fn counted(text: &str, style: Style) -> [(&str, Style); 4] {
    let (body, close) = text
        .strip_suffix(')')
        .map_or((text, ""), |body| (body, ")"));
    let digits = |n: &str| !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit());
    let split = body.rsplit_once(" -").and_then(|(rest, removed)| {
        let (before, added) = rest.rsplit_once('+')?;
        let opened = before.is_empty() || before.ends_with([' ', '(']);
        (opened && digits(added) && digits(removed)).then_some((before.len(), rest.len()))
    });
    let Some((plus, minus)) = split else {
        return [(text, style), ("", style), ("", style), ("", style)];
    };
    let (rest, removed) = body.split_at(minus);
    let (before, added) = rest.split_at(plus);
    [
        (before, style),
        (added, style.patch(theme::style(Role::Added))),
        (removed, style.patch(theme::style(Role::Removed))),
        (close, style),
    ]
}

/// Appends `text` in `style` to `row`, its counts drawn as [`counted`]
/// draws them.
pub(crate) fn push_counted(row: &mut Row, text: &str, style: Style) {
    for (piece, style) in counted(text, style) {
        row.push(piece, style);
    }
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

/// Whether `heading` is an edit's or a write's, after the name of the
/// agent asking, if any, rather than a command's or another call's.
fn is_change(heading: &str) -> bool {
    let call = heading
        .split_once(": ")
        .filter(|(agent, _)| !agent.contains(' '))
        .map_or(heading, |(_, call)| call);
    call.starts_with("edit ") || call.starts_with("write ")
}

/// A step's row for `text` in `style`, whose counts are drawn as
/// [`counted`] draws them when it's an edit's or a write's heading; any
/// other call's text is left as it is.
fn heading_row(text: &str, style: Style) -> Row {
    if !is_change(text) {
        return step_row(text, style);
    }
    let mut row = Row::new(Mark::Step.lead(), vec![Span::raw("  ")]);
    push_counted(&mut row, text, style);
    row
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
