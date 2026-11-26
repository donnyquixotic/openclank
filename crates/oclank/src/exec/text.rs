//! `exec`'s text output: the answer as it streams on standard output, and
//! on standard error the errors and what the view shows of the tool calls,
//! the reasoning and the requests, as the interface shows them. On a
//! terminal, control characters show as placeholders, as in the interface.

use std::borrow::Cow;
use std::io::{self, Write};

use oclank_core::frontend::{Activity, Event, EventKind, Shown, View, delegation_line};
use oclank_core::record::{Goal, HookRan, HookResult, RecordBody};
use oclank_core::redact::Redactor;

/// Which streams are terminals, where control characters are shown as
/// placeholders, as the interface shows them; text piped or redirected
/// stays as written.
#[derive(Clone, Copy)]
pub(super) struct Terminals {
    pub(super) out: bool,
    pub(super) err: bool,
}

/// The text printer of one session.
pub(super) struct Text {
    activity: Activity,
    terminals: Terminals,
    /// Whether reasoning was printed since standard error's last line ended.
    reasoning: bool,
}

impl Text {
    /// The printer showing what `view` shows on `terminals`.
    pub(super) const fn new(view: View, terminals: Terminals) -> Self {
        Self {
            activity: Activity::new(view),
            terminals,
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
                out.write_all(shown(text, self.terminals.out).as_bytes())?;
                out.flush()
            }
            EventKind::ReasoningDelta { text, .. } if self.activity.view() == View::Verbose => {
                self.reasoning = true;
                err.write_all(shown(text, self.terminals.err).as_bytes())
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
            | EventKind::Diff(_)
            | EventKind::CommandOutput { .. }
            | EventKind::Retrying { .. } => Ok(()),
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
            RecordBody::HookRan(ran) => match hook_line(ran) {
                Some(line) => self.line(err, &redactor.redact(&format!("oclank: {line}"))),
                None => Ok(()),
            },
            // How it ended is said once the run ends.
            RecordBody::Goal(Goal::Verdict {
                verdict, reason, ..
            }) => self.line(
                err,
                &redactor.redact(&format!("oclank: goal {verdict}: {reason}")),
            ),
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
            | RecordBody::InputDelivered(_)
            | RecordBody::SkillLoaded(_)
            | RecordBody::FileAttached(_)
            | RecordBody::ImageAttached(_)
            | RecordBody::Compacted(_)
            | RecordBody::FileBefore(_)
            | RecordBody::TurnFiles(_)
            | RecordBody::Undone(_)
            | RecordBody::Delegated(_)
            | RecordBody::AgentReport(_)
            | RecordBody::BackgroundCommandEnded(_)
            | RecordBody::Applied(_)
            | RecordBody::ApplyStarted(_)
            | RecordBody::ApplyFailed(_)
            | RecordBody::Discarded(_)
            | RecordBody::ChildOf(_)
            | RecordBody::CommandStarted(_)
            | RecordBody::CommandRan(_)
            | RecordBody::RequestStarted(_)
            | RecordBody::ModelOutput(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::Goal(Goal::Set { .. } | Goal::Stopped { .. }) => Ok(()),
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
        let text = shown(text, self.terminals.err);
        writeln!(err, "{}", text.trim_end_matches('\n'))
    }

    fn end_reasoning(&mut self, err: &mut impl Write) -> io::Result<()> {
        if std::mem::take(&mut self.reasoning) {
            writeln!(err)?;
        }
        Ok(())
    }
}

/// `text` as a stream shows it: inert on a terminal.
fn shown(text: &str, terminal: bool) -> Cow<'_, str> {
    if terminal {
        oclank_tui::inert(text)
    } else {
        Cow::Borrowed(text)
    }
}

/// What a hook's run says on standard error: a refusal, a failure, a
/// continuation or an end; `None` for one that changed nothing or added to a
/// result.
fn hook_line(ran: &HookRan) -> Option<String> {
    let command = &ran.command;
    match &ran.result {
        HookResult::Refused { reason } => Some(format!("hook `{command}` refused it: {reason}")),
        HookResult::Failed { why } => Some(format!("hook failed: `{command}` {why}")),
        HookResult::Continued { reason } => Some(format!("Stop hook `{command}`: {reason}")),
        HookResult::Ended => Some(format!("Stop hook `{command}` ended the turn")),
        HookResult::Nothing | HookResult::Added { .. } => None,
    }
}

#[cfg(test)]
mod tests;
