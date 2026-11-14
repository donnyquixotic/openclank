//! The transcript: what the session's events say, as rows. Finished rows go
//! to the terminal's scrollback once and never change; the reply still
//! streaming, and input and notes queued behind it, stay live until their
//! turn ends.
//!
//! A streaming reply is cut where a block ends: after a blank line, outside
//! a fenced code block, before a line that starts in its first column. Each
//! piece is rendered on its own, so the rows a reply ends with depend only on
//! its text, never on how the text was split into deltas.
//!
//! Every row reaches the screen screened by the session's redactor as one
//! unit with its fixed wording. Rendering Markdown decodes entities and
//! escapes, which can spell what the engine's redactor never saw; a reply
//! piece whose rendered text the screen would change is shown as its source
//! text instead, which the engine already redacted.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::{iter, mem};

use oclank_core::frontend::{Event, EventKind, ShellMenu, ShellPromptId};
use oclank_core::record::{ConfigSource, InputState, Op, RecordBody, TurnEnd, UserInput};
use oclank_core::redact::Redactor;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use crate::markdown;
use crate::row::{self, Row};

/// The transcript of one session, fed its events in order.
pub(crate) struct Transcript {
    redactor: Arc<Redactor>,
    /// Units ready for the scrollback, oldest first: each entry, or each
    /// piece of a reply, with the blank row before it.
    finished: Vec<Finished>,
    /// Whether any row was finished, so the next entry starts after a blank
    /// row.
    started: bool,
    reply: Option<Reply>,
    /// Input that arrived while a turn ran, and notes made then, shown live
    /// until the turn ends.
    queued: Vec<Vec<Row>>,
    running: bool,
    /// Displayed operations keep their tool class and whether their preview was shown.
    operations: BTreeMap<Op, changes::Operation>,
}

/// One complete scrollback unit, optionally carrying the command consent it presents.
pub(crate) struct Finished {
    pub(crate) rows: Vec<Row>,
    pub(crate) command: Option<ShellPromptId>,
}

/// The text of one attempt's reply, and how much of it is finished.
struct Reply {
    op: Op,
    attempt: u32,
    source: String,
    /// The byte offset in `source` up to which rows are finished.
    finished: usize,
    cuts: Cuts,
}

impl Transcript {
    /// An empty transcript whose rows are screened by `redactor`, the
    /// session's.
    #[must_use]
    pub(crate) const fn new(redactor: Arc<Redactor>) -> Self {
        Self {
            redactor,
            finished: Vec::new(),
            started: false,
            reply: None,
            queued: Vec::new(),
            running: false,
            operations: BTreeMap::new(),
        }
    }

    /// Takes in one event.
    pub(crate) fn apply(&mut self, event: &Event) {
        match &event.kind {
            EventKind::TextDelta { op, attempt, text } => self.stream(*op, *attempt, text),
            EventKind::Record(appended) => self.record(&appended.record.body),
            EventKind::Change { op, display } => self.change(*op, display),
            EventKind::ShellPrompt { id, menu } => match menu {
                ShellMenu::Initial { .. } => (),
                ShellMenu::Command { display, .. } | ShellMenu::Rule { display } => {
                    self.shell_preview(*id, display);
                }
            },
            EventKind::Permissions(event) => match event {
                oclank_core::frontend::PermissionEvent::CommandHandled => {}
                oclank_core::frontend::PermissionEvent::Loading => {
                    self.notice(&["Reloading permissions."]);
                }
                oclank_core::frontend::PermissionEvent::Question { display, .. } => {
                    self.notice(&display.lines().collect::<Vec<_>>());
                }
                oclank_core::frontend::PermissionEvent::Applied {
                    mode,
                    max_mode,
                    diagnostics,
                } => {
                    self.notice(&[format!(
                        "Permissions: {}; Project cap: {}.",
                        crate::status::mode_name(*mode),
                        crate::status::mode_name(*max_mode)
                    )]);
                    self.notice(
                        &diagnostics
                            .iter()
                            .flat_map(|text| text.lines())
                            .collect::<Vec<_>>(),
                    );
                }
                oclank_core::frontend::PermissionEvent::Stopped { message } => {
                    self.notice(&message.lines().collect::<Vec<_>>());
                }
            },
            EventKind::ReasoningDelta { .. } | EventKind::Meter(_) => {}
        }
    }

    /// The units finished since the last call, for the scrollback.
    pub(crate) fn take_finished(&mut self) -> Vec<Finished> {
        mem::take(&mut self.finished)
    }

    /// The units still changing: the unfinished end of the reply, then the
    /// input queued behind it, each with the blank row before it.
    #[must_use]
    pub(crate) fn live(&self) -> Vec<Vec<Row>> {
        let mut units = Vec::new();
        let mut started = self.started;
        let tail = self
            .reply
            .as_ref()
            .map(|reply| self.rendered(&reply.source[reply.finished..]))
            .unwrap_or_default();
        for entry in iter::once(&tail).chain(&self.queued) {
            if entry.is_empty() {
                continue;
            }
            let mut unit = Vec::with_capacity(entry.len() + 1);
            if started {
                unit.push(Row::default());
            }
            unit.extend(entry.iter().cloned());
            units.push(unit);
            started = true;
        }
        units
    }

    fn record(&mut self, body: &RecordBody) {
        match body {
            RecordBody::UserInput(input) => {
                let rows = self.composed(input_rows(input));
                match input.state {
                    InputState::Immediate => {
                        self.end_reply();
                        self.finish(rows);
                    }
                    InputState::Queued => self.queued.push(rows),
                }
            }
            RecordBody::ModelOutput(output) => {
                self.end_reply_of(output.op, output.attempt);
                if output.truncated_output {
                    self.note("the reply was cut at the output limit");
                }
            }
            RecordBody::RequestOutcome(outcome) => {
                self.end_reply_of(outcome.op, outcome.attempt);
                if let Some(error) = &outcome.error {
                    self.error(&error.message);
                }
            }
            // An engine error names a command it refused, or a step that
            // ends the turn; either way the reply is left whole.
            RecordBody::Error(error) => {
                let rows = self.composed(vec![error_row(&error.message)]);
                self.show(rows);
            }
            RecordBody::Bindings(bindings) if bindings.source == ConfigSource::Command => {
                let model = &bindings.session_model;
                self.notice(&[format!("switched to {model}, from the next turn")]);
            }
            RecordBody::Policy(oclank_core::record::Policy {
                source: ConfigSource::AlwaysAnswer,
                declined: Some(declined),
                ..
            }) => {
                let reason = match declined {
                    oclank_core::record::GrantDecline::Invalid => {
                        "the proposed rule is no longer valid"
                    }
                    oclank_core::record::GrantDecline::Credential => {
                        "the proposed rule carries a credential"
                    }
                    oclank_core::record::GrantDecline::NoRoom => {
                        "the policy has no room for the proposed rule"
                    }
                };
                self.notice(&[format!(
                    "Rule not saved: {reason}. This approval applies to this command only."
                )]);
            }
            RecordBody::ToolCall(call) => self.tool_call(call),
            RecordBody::ApprovalRequested(requested) => {
                self.change(requested.op, &requested.display);
            }
            RecordBody::ToolOutcome(outcome) => self.tool_outcome(outcome),
            RecordBody::TurnStarted(_) => self.running = true,
            RecordBody::TurnFinished(finished) => {
                self.running = false;
                self.end_reply();
                if let Some(note) = turn_note(finished.reason) {
                    self.note(note);
                }
                for rows in mem::take(&mut self.queued) {
                    self.finish(rows);
                }
            }
            RecordBody::Header(_)
            | RecordBody::SegmentClosed(_)
            | RecordBody::Repair(_)
            | RecordBody::Resumed(_)
            | RecordBody::Shutdown(_)
            | RecordBody::Title(_)
            | RecordBody::Policy(_)
            | RecordBody::Bindings(_)
            | RecordBody::Command(_)
            | RecordBody::RequestReserved(_)
            | RecordBody::PermissionDecided(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ProcessStarted(_)
            | RecordBody::Reconciled(_)
            | RecordBody::Checkpoint(_)
            | RecordBody::UndoIntent(_)
            | RecordBody::UndoOutcome(_)
            | RecordBody::CompactionStarted(_)
            | RecordBody::Compaction(_)
            | RecordBody::CompactionFailed(_) => {}
        }
    }

    fn stream(&mut self, op: Op, attempt: u32, text: &str) {
        let mut reply = match self.reply.take() {
            Some(reply) if (reply.op, reply.attempt) == (op, attempt) => reply,
            other => {
                if let Some(earlier) = other {
                    self.close(&earlier);
                }
                Reply {
                    op,
                    attempt,
                    source: String::new(),
                    finished: 0,
                    cuts: Cuts::default(),
                }
            }
        };
        reply.source.push_str(text);
        while let Some(cut) = reply.cuts.next(&reply.source) {
            let rows = self.rendered(&reply.source[reply.finished..cut]);
            self.finish(rows);
            reply.finished = cut;
        }
        self.reply = Some(reply);
    }

    fn end_reply_of(&mut self, op: Op, attempt: u32) {
        if self
            .reply
            .as_ref()
            .is_some_and(|reply| (reply.op, reply.attempt) == (op, attempt))
        {
            self.end_reply();
        }
    }

    /// Finishes the reply streaming now, if one is.
    pub(super) fn end_reply(&mut self) {
        if let Some(reply) = self.reply.take() {
            self.close(&reply);
        }
    }

    fn close(&mut self, reply: &Reply) {
        let rows = self.rendered(&reply.source[reply.finished..]);
        self.finish(rows);
    }

    fn error(&mut self, message: &str) {
        let rows = self.composed(vec![error_row(message)]);
        self.finish(rows);
    }

    fn note(&mut self, note: &str) {
        let rows = self.composed(vec![note_row(note)]);
        self.finish(rows);
    }

    /// Shows a note of `lines` made outside a turn's own course, placed as
    /// [`Self::show`] places it, so a reply is never split by it.
    pub(crate) fn notice(&mut self, lines: &[impl AsRef<str>]) {
        let rows = self.composed(lines.iter().map(|line| note_row(line.as_ref())).collect());
        self.show(rows);
    }

    /// Shows `rows` at once between turns, and after the running turn's
    /// rows while one runs.
    fn show(&mut self, rows: Vec<Row>) {
        if self.running {
            self.queued.push(rows);
        } else {
            self.end_reply();
            self.finish(rows);
        }
    }

    /// Adds one entry's rows to the finished ones as a unit, after a blank
    /// row when an entry came before.
    pub(super) fn finish(&mut self, rows: Vec<Row>) {
        self.finish_unit(rows, None);
    }

    /// Finishes a unit with the operation whose command consent depends on its rendering.
    fn finish_unit(&mut self, rows: Vec<Row>, command: Option<ShellPromptId>) {
        if rows.is_empty() {
            return;
        }
        let mut unit = Vec::with_capacity(rows.len() + 1);
        if self.started {
            unit.push(Row::default());
        }
        unit.extend(rows);
        self.finished.push(Finished {
            rows: unit,
            command,
        });
        self.started = true;
    }

    /// A piece of a reply as rendered Markdown, or as its source text when
    /// the screen would change the rendered text.
    fn rendered(&self, source: &str) -> Vec<Row> {
        let rows = markdown::render(source);
        if self.passes(&rows) {
            rows
        } else {
            self.composed(source.trim_end().lines().map(Row::plain).collect())
        }
    }

    /// `rows` as they may be shown: unchanged when the screen leaves their
    /// text alone, or else the screened text, unstyled.
    pub(super) fn composed(&self, rows: Vec<Row>) -> Vec<Row> {
        if self.passes(&rows) {
            return rows;
        }
        self.redactor
            .screen(&unit_text(&rows))
            .lines()
            .map(Row::plain)
            .collect()
    }

    /// Whether the screen leaves `rows`, read as one unit, unchanged.
    fn passes(&self, rows: &[Row]) -> bool {
        let text = unit_text(rows);
        self.redactor.screen(&text) == text
    }
}

pub(super) fn error_row(message: &str) -> Row {
    let mut row = Row::default();
    row.push(&format!("error: {message}"), Style::new().fg(Color::Red));
    row
}

pub(super) fn note_row(text: &str) -> Row {
    let mut row = Row::default();
    row.push(
        text,
        Style::new().add_modifier(Modifier::DIM | Modifier::ITALIC),
    );
    row
}

/// `rows` as one text, a line for each.
fn unit_text(rows: &[Row]) -> String {
    rows.iter().map(Row::text).collect::<Vec<_>>().join("\n")
}

fn input_rows(input: &UserInput) -> Vec<Row> {
    let prompt = row::PROMPT_STYLE;
    let mut rows: Vec<Row> = input
        .text
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let lead = if index == 0 { row::PROMPT } else { row::HANG };
            let mut row = Row::new(vec![Span::styled(lead, prompt)], vec![Span::raw(row::HANG)]);
            row.push(line, Style::new());
            row
        })
        .collect();
    if input.state == InputState::Queued
        && let Some(last) = rows.last_mut()
    {
        last.push(" (queued)", Style::new().add_modifier(Modifier::DIM));
    }
    rows
}

/// What the transcript says about how a turn ended, when it says anything.
const fn turn_note(reason: TurnEnd) -> Option<&'static str> {
    match reason {
        TurnEnd::Completed | TurnEnd::Error => None,
        TurnEnd::Cancelled => Some("cancelled"),
        TurnEnd::Budget => Some("stopped: the session budget is spent"),
        TurnEnd::MaxSteps => Some("stopped: the turn reached its step limit"),
        TurnEnd::Interrupted => Some("interrupted"),
    }
}

/// Finds the cuts in a reply as its text grows, resuming where the last
/// search stopped.
#[derive(Default)]
struct Cuts {
    /// The start of the first line not yet complete.
    line: usize,
    /// Whether the line at `line` was already judged as a cut.
    judged: bool,
    /// The fence character and length of the open fenced code block.
    fence: Option<(char, usize)>,
    after_blank: bool,
}

impl Cuts {
    /// The next cut in `source`, which only ever grows.
    fn next(&mut self, source: &str) -> Option<usize> {
        loop {
            let rest = source.get(self.line..).filter(|rest| !rest.is_empty())?;
            if !self.judged {
                self.judged = true;
                if self.after_blank
                    && self.fence.is_none()
                    && !rest.starts_with(char::is_whitespace)
                {
                    return Some(self.line);
                }
            }
            let end = rest.find('\n')?;
            let line = &rest[..end];
            self.fence = fence_after(line, self.fence);
            self.after_blank = line.trim().is_empty();
            self.line += end + 1;
            self.judged = false;
        }
    }
}

/// The open fence after `line`, given the one open before it.
fn fence_after(line: &str, open: Option<(char, usize)>) -> Option<(char, usize)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let marker = &line[indent..];
    let Some(c) = marker.chars().next().filter(|c| matches!(c, '`' | '~')) else {
        return open;
    };
    let length = marker.len() - marker.trim_start_matches(c).len();
    if indent > 3 || length < 3 {
        return open;
    }
    match open {
        None => Some((c, length)),
        Some((open_c, open_length))
            if c == open_c && length >= open_length && marker[length..].trim().is_empty() =>
        {
            None
        }
        Some(_) => open,
    }
}

mod changes;
#[cfg(test)]
mod tests;
