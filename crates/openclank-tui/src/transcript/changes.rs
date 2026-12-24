//! Tool previews and outcomes, each shown once per operation: an edit's
//! change or a command, then how it ended.

use std::borrow::Cow;
use std::{iter, mem};

use openclank_core::frontend::{Shown, View, delegation, delegation_line};
use openclank_core::record::{Delegated, Op, RecordBody, ToolIntent, ToolStatus};
use openclank_core::tools::{TodoArgs, TodoStatus};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use super::{Transcript, error_row, note_row, note_style, output_row};
use crate::mark::{self, Mark};
use crate::row::{self, Nest, Row};
use crate::screen;
use crate::theme::{self, Role};

/// How many rows of a result show until it's expanded.
const COLLAPSED: usize = 3;

/// How many rows of a diff show under its heading until it's expanded,
/// its `@@` lines among them.
const DIFF_COLLAPSED: usize = 20;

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
        vec![call_row(&self.call(view)).touching()]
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
        if let Some(delegation) = self.delegations.get_mut(&delegated.op) {
            delegated.label.clone_into(&mut delegation.agent);
        }
    }

    /// Shows what the call `op` will do, as its question opens; what it
    /// returns hangs under it.
    pub(crate) fn approval(&mut self, op: Op, display: &str) {
        self.request(display);
        self.parent = Some(op);
    }

    /// Shows what a call another session asks for will do, as its question
    /// opens: nothing it returns shows here, and a reply held back stays so.
    pub(crate) fn request(&mut self, display: &str) {
        let rows = change_rows(display);
        if !self.reply.as_ref().is_some_and(|reply| reply.held) {
            self.end_reply();
        }
        let settling = mem::take(&mut self.settling);
        self.finish(rows);
        self.settling = settling;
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

    /// Whether a command the turn waits for runs outside the sandbox.
    pub(crate) fn command_outside(&self) -> bool {
        self.activity.command_outside()
    }

    /// Shows what the view shows of a change allowed without a prompt, the
    /// todo list with each step's mark.
    pub(super) fn change(&mut self, op: Op, display: &str) {
        let todo = self.activity.is_todo(op);
        match self.activity.change(op, display) {
            Some(Shown::Display(_)) if todo => {
                if let Some(rows) = self.todo.as_ref().map(todo_rows) {
                    self.end_reply();
                    let folded = self.minimal().then(Vec::new);
                    self.push_unit(rows, folded, false);
                }
            }
            shown => self.shown(op, shown, None),
        }
    }

    /// Shows what the view shows of the call `op`'s record `body`.
    pub(super) fn show_activity(&mut self, op: Op, body: &RecordBody) {
        let shown = self.activity.record(body);
        self.shown(op, shown, None);
    }

    /// Shows how a call ended, after a delegation's call line.
    pub(super) fn tool_outcome(&mut self, op: Op, body: &RecordBody) {
        let call = self
            .delegations
            .remove(&op)
            .map(|delegation| delegation.call(self.activity.view()));
        let shown = self.activity.record(body);
        self.shown(op, shown, call.as_deref());
    }

    /// Finishes `shown`'s rows for the call `op`, after a `call` line, if
    /// any: a display, which what the call returns hangs under, a line, or
    /// what the call returned.
    fn shown(&mut self, op: Op, shown: Option<Shown>, call: Option<&str>) {
        let call = call.map(|call| call_row(call).touching());
        match shown {
            Some(Shown::Display(display)) => {
                let rows = change_rows(&display);
                let kept = if display.lines().next().is_some_and(is_change) {
                    1 + DIFF_COLLAPSED
                } else {
                    COLLAPSED
                };
                self.end_reply();
                let collapsed = self.folded(&rows, kept, Some(Nest::Under));
                self.push_unit(rows, collapsed, false);
                self.parent = Some(op);
            }
            Some(Shown::Line(line)) => {
                self.end_reply();
                let rows = call
                    .into_iter()
                    .chain([heading_row(&line, note_style()).touching()]);
                self.finish(rows.collect());
            }
            Some(Shown::Result(text)) => self.result(op, call, &text, None),
            // Scrollback can't be redrawn, so a step that failed says so
            // below what it returned.
            Some(Shown::Failed {
                text,
                call: named,
                status,
            }) => {
                let (mark, how) = match status {
                    ToolStatus::Denied => (Mark::Failed, " refused"),
                    ToolStatus::Cancelled => (Mark::Stopped, " cancelled"),
                    ToolStatus::Ok
                    | ToolStatus::Error
                    | ToolStatus::Timeout
                    | ToolStatus::NotExecuted
                    | ToolStatus::Interrupted => (Mark::Failed, " failed"),
                };
                let room = CALL_CELLS.saturating_sub(screen::width(how));
                let ended = format!("{}{how}", screen::cut(&named, room));
                let closing = marked(mark, &ended, mark.style());
                self.result(op, call, &text, Some(closing));
            }
            None => {
                if let Some(call) = call {
                    self.end_reply();
                    self.finish(vec![call]);
                }
            }
        }
    }

    /// Finishes `text`, what the call `op` returned, then `closing`, which
    /// is never folded: under `call`'s line, or hung under the call's
    /// display when that's the last unit finished, or else as an entry of
    /// its own.
    fn result(&mut self, op: Op, call: Option<Row>, text: &str, closing: Option<Row>) {
        // A reply or reasoning still open is finished first, so that, coming
        // between the call and this result, it keeps the result from hanging.
        self.end_reply();
        self.end_reasoning();
        let hung = call.is_none() && self.parent == Some(op);
        let under = hung || call.is_some();
        let lines: Vec<&str> = if text.is_empty() {
            Vec::new()
        } else {
            result_lines(text).collect()
        };
        // The corner points from the first line with something on it.
        let corner = lines.iter().position(|line| !line.trim().is_empty());
        let output = lines.iter().enumerate().map(|(index, line)| match under {
            false => output_row(line),
            true if Some(index) == corner => output_row(line).nested(Nest::First),
            true => output_row(line).nested(Nest::Under),
        });
        let nest = under.then_some(Nest::Under);
        let lead = usize::from(call.is_some());
        let mut rows: Vec<Row> = call.into_iter().chain(output).collect();
        let mut collapsed = self.folded(&rows, lead + COLLAPSED, nest);
        if let Some(closing) = closing {
            if let Some(collapsed) = &mut collapsed {
                collapsed.push(closing.clone());
            }
            rows.push(closing);
        }
        self.push_unit(rows, collapsed, hung);
    }

    /// `rows` as shown until expanded, outside the verbose view: the first
    /// `kept` and a line, nested as `nest` says, counting the rest; `None`
    /// when no more than one would be left out.
    fn folded(&self, rows: &[Row], kept: usize, nest: Option<Nest>) -> Option<Vec<Row>> {
        let hidden = rows.len().saturating_sub(kept);
        if hidden < 2 || self.activity.view() == View::Verbose {
            return None;
        }
        let more = note_row(&format!(
            "{} +{hidden} lines (ctrl+o to expand)",
            mark::ellipsis()
        ));
        let more = match nest {
            Some(nest) => more.nested(nest),
            None => more,
        };
        Some(rows[..kept].iter().cloned().chain([more]).collect())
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

/// A hunk's rows as a code editor shows a change: a gutter holding only
/// `+`, `-` or nothing, a space, then the code without the indentation all
/// its lines share, wrapped lines hung under the code.
fn hunk_rows(hunk: &[Cow<'_, str>]) -> Vec<Row> {
    // Tabs are spaces by now, so a space is a cell.
    let indent = |code: &str| code.len() - code.trim_start_matches(' ').len();
    let shared = hunk
        .iter()
        .filter_map(|line| line.strip_prefix(['+', '-', ' ']))
        .filter(|code| !code.trim().is_empty())
        .map(indent)
        .min()
        .unwrap_or(0);
    hunk.iter()
        .map(|line| {
            let style = diff_style(line);
            // The gutter leads the row, so a wrap never leaves it alone.
            let (gutter, text) = match line.split_at_checked(1) {
                Some((sign @ ("+" | "-" | " "), code)) => (
                    vec![Span::styled(format!("{sign} "), style)],
                    &code[indent(code).min(shared)..],
                ),
                _ => (Vec::new(), &**line),
            };
            let mut row = Row::new(gutter, vec![Span::raw("  ")]);
            row.push(text, style);
            row
        })
        .collect()
}

/// A call's display as rows: its line, then under it an edit's or a
/// write's diff, or any other call's lines as they are.
fn change_rows(display: &str) -> Vec<Row> {
    let mut lines = display.lines();
    let Some(heading) = lines.next() else {
        return Vec::new();
    };
    let rest = if is_change(heading) {
        diff_rows(lines)
    } else {
        lines.map(Row::plain).collect()
    };
    iter::once(call_row(heading))
        .chain(rest.into_iter().map(|row| row.nested(Nest::Under)))
        .collect()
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

/// `heading` split after the name of the agent asking, if any, and the
/// colon after it.
fn asker(heading: &str) -> (&str, &str) {
    heading
        .split_once(": ")
        .filter(|(agent, _)| !agent.contains(' '))
        .map_or(("", heading), |(agent, _)| {
            heading.split_at(agent.len() + 2)
        })
}

/// Whether `heading` is an edit's or a write's, after the name of the
/// agent asking, if any, rather than a command's or another call's.
fn is_change(heading: &str) -> bool {
    let (_, call) = asker(heading);
    call.starts_with("edit ") || call.starts_with("write ")
}

/// A call's line: ●, then its verb bold, with the agent asking, if any,
/// and a delegation's agent, then the rest plain, an edit's or a write's
/// counts drawn as [`counted`] draws them; a command of the session's own
/// as [`command_row`] draws it.
fn call_row(text: &str) -> Row {
    if let Some(command) = text.strip_prefix("$ ") {
        return command_row(command, Style::new());
    }
    let (agent, call) = asker(text);
    let verb = if call.starts_with("delegate ") {
        call.find(": ").map_or(call.len(), |at| at + 1)
    } else {
        call.find(' ').unwrap_or(call.len())
    };
    let (verb, rest) = text.split_at(agent.len() + verb);
    let mut row = Row::new(Mark::Step.lead(), vec![Span::raw("  ")]);
    row.push(verb, Style::new().add_modifier(Modifier::BOLD));
    if is_change(text) {
        push_counted(&mut row, rest, Style::new());
    } else {
        row.push(rest, Style::new());
    }
    row
}

/// A command of the session's own: its `$`, bold, in the mark's place and
/// colour, then `command` in `style`.
fn command_row(command: &str, style: Style) -> Row {
    let lead = Span::styled("$ ", Mark::Step.style().add_modifier(Modifier::BOLD));
    let mut row = Row::new(vec![lead], vec![Span::raw("  ")]);
    row.push(command, style);
    row
}

/// A step's row for `text` in `style`, whose counts are drawn as
/// [`counted`] draws them when it's an edit's or a write's heading, and a
/// command of the session's own as [`command_row`] draws it; any other
/// call's text is left as it is.
fn heading_row(text: &str, style: Style) -> Row {
    if let Some(command) = text.strip_prefix("$ ") {
        return command_row(command, style);
    }
    if !is_change(text) {
        return marked(Mark::Step, text, style);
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
