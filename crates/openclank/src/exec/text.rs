//! `exec`'s text output: the answer as it streams on standard output, and
//! on standard error the errors and what the view shows of the tool calls,
//! the reasoning and the requests, as the interface shows them. On a
//! terminal, control characters show as placeholders, as in the interface.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Write};

use openclank_core::frontend::{
    Activity, Event, EventKind, Shown, View, delegation_line, hook_line,
};
use openclank_core::record::{Goal, Op, RecordBody, ToolIntent};
use openclank_core::redact::Redactor;
use openclank_core::tools::DelegateArgs;

/// The columns a delegation's line fits in outside the verbose view.
const DELEGATION_COLUMNS: u16 = 80;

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
    /// Whether the answer was printed since standard output's last line
    /// ended.
    answering: bool,
    /// The request failure printed last, so a retry that fails the same way
    /// isn't printed again.
    failed: Option<(Op, String)>,
    /// Each `delegate` call until its outcome prints its line, with its
    /// agent's label once it started.
    delegating: BTreeMap<Op, (ToolIntent, Option<String>)>,
}

impl Text {
    /// The printer showing what `view` shows on `terminals`.
    pub(super) const fn new(view: View, terminals: Terminals) -> Self {
        Self {
            activity: Activity::new(view),
            terminals,
            reasoning: false,
            answering: false,
            failed: None,
            delegating: BTreeMap::new(),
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
                self.answering |= !text.is_empty();
                out.write_all(shown(text, self.terminals.out).as_bytes())?;
                out.flush()
            }
            EventKind::ReasoningDelta { text, .. } if self.activity.view() == View::Verbose => {
                self.reasoning = true;
                err.write_all(shown(text, self.terminals.err).as_bytes())
            }
            EventKind::Change { op, display } => {
                let shown = self.activity.change(*op, display);
                self.shown(shown, out, err)
            }
            EventKind::Record(appended) => self.record(&appended.record.body, redactor, out, err),
            EventKind::ReasoningDelta { .. }
            | EventKind::Meter(_)
            | EventKind::Context(_)
            | EventKind::Permissions(_)
            | EventKind::UndoAsks { .. }
            | EventKind::Changes { .. }
            | EventKind::Forked { .. }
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
                self.end_answer(out)
            }
            RecordBody::Error(error) => self.line(
                out,
                err,
                &redactor.redact(&format!("openclank: {}", error.message)),
            ),
            RecordBody::HookRan(ran) => match hook_line(ran, self.activity.view()) {
                Some(line) => self.line(out, err, &redactor.redact(&format!("openclank: {line}"))),
                None => Ok(()),
            },
            // How it ended is said once the run ends.
            RecordBody::Goal(Goal::Verdict {
                verdict, reason, ..
            }) => self.line(
                out,
                err,
                &redactor.redact(&format!("openclank: goal {verdict}: {reason}")),
            ),
            RecordBody::RequestOutcome(outcome) => {
                if let Some(error) = &outcome.error {
                    let failed = Some((outcome.op, error.message.clone()));
                    if self.failed != failed {
                        self.line(
                            out,
                            err,
                            &redactor.redact(&format!("openclank: {}", error.message)),
                        )?;
                        self.failed = failed;
                    }
                }
                let shown = self.activity.record(body);
                self.shown(shown, out, err)
            }
            RecordBody::ToolIntent(intent) => {
                self.activity.record(body);
                if intent.tool == DelegateArgs::NAME {
                    self.delegating.insert(intent.op, (intent.clone(), None));
                }
                Ok(())
            }
            RecordBody::Delegated(delegated) => {
                if let Some((_, label)) = self.delegating.get_mut(&delegated.op) {
                    label.clone_from(&delegated.label);
                }
                Ok(())
            }
            RecordBody::ToolOutcome(outcome) => {
                if let Some((intent, label)) = self.delegating.remove(&outcome.op)
                    && let Some(line) = delegation_line(&intent, label.as_deref())
                {
                    let line = if self.activity.view() == View::Verbose {
                        line
                    } else {
                        openclank_tui::cut(&line, DELEGATION_COLUMNS)
                    };
                    self.line(out, err, &line)?;
                }
                let shown = self.activity.record(body);
                self.shown(shown, out, err)
            }
            RecordBody::ToolCall(_) | RecordBody::ApprovalRequested(_) => {
                let shown = self.activity.record(body);
                self.shown(shown, out, err)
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
            | RecordBody::CompactedInTurn(_)
            | RecordBody::FileBefore(_)
            | RecordBody::TurnFiles(_)
            | RecordBody::Undone(_)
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

    fn shown(
        &mut self,
        shown: Option<Shown>,
        out: &mut impl Write,
        err: &mut impl Write,
    ) -> io::Result<()> {
        match shown {
            Some(
                Shown::Display(text)
                | Shown::Line(text)
                | Shown::Result(text)
                | Shown::Failed { text, .. },
            ) => self.line(out, err, &text),
            None => Ok(()),
        }
    }

    /// Writes `text` to `err` as whole lines, after the reasoning before
    /// it, and after the answer's line on `out` ends, so the two never run
    /// together where both streams go to one place.
    fn line(&mut self, out: &mut impl Write, err: &mut impl Write, text: &str) -> io::Result<()> {
        self.end_answer(out)?;
        self.end_reasoning(err)?;
        let text = shown(text, self.terminals.err);
        writeln!(err, "{}", text.trim_end_matches('\n'))
    }

    fn end_answer(&mut self, out: &mut impl Write) -> io::Result<()> {
        if std::mem::take(&mut self.answering) {
            writeln!(out)?;
            out.flush()?;
        }
        Ok(())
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
        openclank_tui::inert(text)
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests;
