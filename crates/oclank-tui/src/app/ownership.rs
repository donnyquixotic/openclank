//! One root command's ownership prompt survives until its matching reconciliation.

use oclank_core::frontend::{Command, Event, EventKind};
use oclank_core::record::{
    JsonObject, Op, Ownership as ProcessOwnership, RecordBody, SessionId, Spill,
};
use oclank_core::redact::Redactor;
use oclank_core::redact::{WITHHELD_MESSAGE, presentation_withheld};
use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::row::Row;

/// Evidence and acknowledgement for the sequential root command stream.
#[derive(Default)]
pub(super) struct Ownership {
    root: Option<SessionId>,
    current: Option<Evidence>,
    prompt: Option<Prompt>,
}

/// The owning command's display and recorded process group.
struct Evidence {
    op: Op,
    command: String,
    pgid: Option<u32>,
}

/// One answer may be sent before durable reconciliation closes the prompt.
struct Prompt {
    evidence: Evidence,
    sent: bool,
}

impl Ownership {
    /// Retains only the pinned root's command evidence and matching reconciliation.
    pub(super) fn apply(&mut self, event: &Event, redactor: &Redactor) {
        if event.depth != 0 || *self.root.get_or_insert(event.session) != event.session {
            return;
        }
        let EventKind::Record(appended) = &event.kind else {
            return;
        };
        match &appended.record.body {
            RecordBody::ToolCall(call) => {
                self.current = Some(Evidence {
                    op: call.op,
                    command: value(&call.tool, redactor),
                    pgid: None,
                });
            }
            RecordBody::ToolIntent(intent) => {
                if let Some(current) = &mut self.current
                    && current.op == intent.op
                    && let Some(command) = command(&intent.args, redactor)
                {
                    current.command = command;
                }
            }
            RecordBody::ProcessStarted(started) => {
                if let Some(current) = &mut self.current
                    && current.op == started.op
                {
                    current.pgid = Some(started.pgid);
                }
            }
            RecordBody::ToolOutcome(outcome) => {
                if let Some(mut evidence) = self.current.take_if(|current| current.op == outcome.op)
                    && let Some(process) = outcome.process
                    && process.ownership == ProcessOwnership::Unknown
                    && self.prompt.is_none()
                {
                    evidence.pgid = process.pgid.or(evidence.pgid);
                    self.prompt = Some(Prompt {
                        evidence,
                        sent: false,
                    });
                }
            }
            RecordBody::Reconciled(reconciled)
                if self
                    .prompt
                    .as_ref()
                    .is_some_and(|prompt| prompt.evidence.op == reconciled.op) =>
            {
                self.prompt = None;
            }
            _ => {}
        }
    }

    /// The command whose ownership acknowledgement is open.
    pub(super) fn prompt_op(&self) -> Option<Op> {
        self.prompt
            .as_ref()
            .filter(|prompt| !prompt.sent)
            .map(|prompt| prompt.evidence.op)
    }

    /// Whether ownership has a prompt that takes ordinary keys.
    pub(super) const fn active(&self) -> bool {
        self.prompt.is_some()
    }

    /// Sends acknowledgement once; quitting remains possible while its record is pending.
    pub(super) fn key(&mut self, key: KeyEvent) -> Option<Command> {
        let prompt = self.prompt.as_mut()?;
        match key.code {
            KeyCode::Char('q') => Some(Command::Quit),
            KeyCode::Char('a') | KeyCode::Enter if !prompt.sent => {
                prompt.sent = true;
                Some(Command::Acknowledge {
                    op: prompt.evidence.op,
                })
            }
            _ => None,
        }
    }

    /// Shows the owning command without resolving or signalling its process.
    pub(super) fn rows(&self) -> Option<Vec<Row>> {
        let prompt = self.prompt.as_ref()?;
        let mut rows = vec![
            Row::plain("A process started by this command may still be running."),
            Row::plain(&prompt.evidence.command),
        ];
        if let Some(pgid) = prompt.evidence.pgid {
            rows.push(Row::plain(&format!("Process group {pgid}.")));
        }
        rows.extend([
            Row::plain("OpenClank cannot check or stop it in this build."),
            Row::plain("› Acknowledge and continue (a, Enter)"),
            Row::plain("  Quit (q)"),
        ]);
        Some(rows)
    }
}

fn command(args: &Spill<JsonObject>, redactor: &Redactor) -> Option<String> {
    let Spill::Inline(args) = args else {
        return None;
    };
    let command = args.get("command")?.as_str()?;
    Some(value(&format!("$ {command}"), redactor))
}

/// `text` as shown, or withheld whole when it would show a credential.
fn value(text: &str, redactor: &Redactor) -> String {
    if presentation_withheld(redactor, text) {
        WITHHELD_MESSAGE.to_owned()
    } else {
        text.to_owned()
    }
}

#[cfg(test)]
mod tests;
