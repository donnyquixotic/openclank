//! `exec`'s text output: the answer as it streams on standard output, and
//! on standard error the errors and what the view shows of the tool calls,
//! the reasoning and the requests, as the interface shows them.

use std::io::{self, Write};

use oclank_core::frontend::{Activity, Event, EventKind, Shown, View, delegation_line};
use oclank_core::record::RecordBody;
use oclank_core::redact::Redactor;

/// The text printer of one session.
pub(super) struct Text {
    activity: Activity,
    /// Whether reasoning was printed since standard error's last line ended.
    reasoning: bool,
}

impl Text {
    /// The printer showing what `view` shows.
    pub(super) const fn new(view: View) -> Self {
        Self {
            activity: Activity::new(view),
            reasoning: false,
        }
    }

    /// Prints `event`: the answer to `out`, and the rest to `err`, an error
    /// line redacted by `redactor`.
    pub(super) fn print(
        &mut self,
        event: &Event,
        redactor: &Redactor,
        out: &mut impl Write,
        err: &mut impl Write,
    ) -> io::Result<()> {
        match &event.kind {
            EventKind::TextDelta { text, .. } => {
                self.end_reasoning(err)?;
                out.write_all(text.as_bytes())?;
                out.flush()
            }
            EventKind::ReasoningDelta { text, .. } if self.activity.view() == View::Verbose => {
                self.reasoning = true;
                err.write_all(text.as_bytes())
            }
            EventKind::Change { op, display } => {
                let shown = self.activity.change(*op, display);
                self.shown(shown, err)
            }
            EventKind::Record(appended) => self.record(&appended.record.body, redactor, out, err),
            EventKind::ReasoningDelta { .. }
            | EventKind::Meter(_)
            | EventKind::Context(_)
            | EventKind::Permissions(_)
            | EventKind::UndoAsks { .. }
            | EventKind::Diff(_) => Ok(()),
        }
    }

    fn record(
        &mut self,
        body: &RecordBody,
        redactor: &Redactor,
        out: &mut impl Write,
        err: &mut impl Write,
    ) -> io::Result<()> {
        match body {
            RecordBody::TurnFinished(_) => {
                self.end_reasoning(err)?;
                writeln!(out)
            }
            RecordBody::Error(error) => {
                self.line(err, &redactor.redact(&format!("oclank: {}", error.message)))
            }
            RecordBody::RequestOutcome(outcome) => {
                if let Some(error) = &outcome.error {
                    self.line(err, &redactor.redact(&format!("oclank: {}", error.message)))?;
                }
                let shown = self.activity.record(body);
                self.shown(shown, err)
            }
            RecordBody::ToolIntent(intent) => {
                self.activity.record(body);
                match delegation_line(intent) {
                    Some(line) => self.line(err, &line),
                    None => Ok(()),
                }
            }
            RecordBody::ToolCall(_)
            | RecordBody::ApprovalRequested(_)
            | RecordBody::ToolOutcome(_) => {
                let shown = self.activity.record(body);
                self.shown(shown, err)
            }
            RecordBody::Header(_)
            | RecordBody::Repair(_)
            | RecordBody::Resumed
            | RecordBody::Shutdown(_)
            | RecordBody::Mode(_)
            | RecordBody::Model(_)
            | RecordBody::TurnStarted(_)
            | RecordBody::UserInput(_)
            | RecordBody::InputReturned(_)
            | RecordBody::SkillLoaded(_)
            | RecordBody::FileAttached(_)
            | RecordBody::ImageAttached(_)
            | RecordBody::Compacted(_)
            | RecordBody::FileBefore(_)
            | RecordBody::TurnFiles(_)
            | RecordBody::Undone(_)
            | RecordBody::Delegated(_)
            | RecordBody::ChildOf(_)
            | RecordBody::CommandStarted(_)
            | RecordBody::CommandRan(_)
            | RecordBody::RequestStarted(_)
            | RecordBody::ModelOutput(_)
            | RecordBody::ApprovalAnswered(_) => Ok(()),
        }
    }

    fn shown(&mut self, shown: Option<Shown>, err: &mut impl Write) -> io::Result<()> {
        match shown {
            Some(Shown::Display(text) | Shown::Line(text) | Shown::Result { text, .. }) => {
                self.line(err, &text)
            }
            None => Ok(()),
        }
    }

    /// Writes `text` as whole lines, after the reasoning before it.
    fn line(&mut self, err: &mut impl Write, text: &str) -> io::Result<()> {
        self.end_reasoning(err)?;
        writeln!(err, "{}", text.trim_end_matches('\n'))
    }

    fn end_reasoning(&mut self, err: &mut impl Write) -> io::Result<()> {
        if std::mem::take(&mut self.reasoning) {
            writeln!(err)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
