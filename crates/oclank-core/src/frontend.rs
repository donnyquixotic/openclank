//! The boundary between the engine and a front-end: the commands a front-end
//! sends and the events the engine emits. A record event carries the line
//! the writer wrote, so the session file, the screen and headless output are
//! three views of one stream; the transient events (text and reasoning as
//! they stream, the spending meter and the change an allowed edit makes)
//! are never persisted.

use std::borrow::Cow;

use serde::Serialize;

use crate::permissions::Decision;
use crate::record::{Appended, Binding, Cost, InputSource, Op, PermissionMode, SessionId};

/// What a front-end asks the engine to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Input from the user, delivered at the next turn start; recorded as
    /// queued when it arrives while a turn runs.
    Submit(Submission),
    /// The user's answer to the approval prompt for `op`.
    Answer { op: Op, answer: PromptAnswer },
    /// Yes to the command prompt for `op`, saving the allow rules `rules`
    /// lists, separated by `;`: the ones the prompt showed, or as edited.
    AnswerAlways { op: Op, rules: String },
    /// Cancels the current step and ends the turn.
    Cancel,
    /// Binds the session model from the next turn on.
    SetModel(Binding),
    /// Changes the permission mode from the next decision on.
    SetMode(PermissionMode),
    /// Asks for the mode and the rules in force.
    ShowPermissions,
    /// Compacts the conversation.
    Compact,
    /// Ends the session cleanly.
    Quit,
}

/// One input from the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submission {
    pub text: String,
    pub source: InputSource,
}

/// What a user can answer at an approval prompt; expiry is the engine's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptAnswer {
    Yes,
    No,
    /// Yes, and what the prompt names is allowed without asking for the rest
    /// of the session.
    ForSession,
}

/// Something the engine emits, in the session it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub session: SessionId,
    pub kind: EventKind,
}

/// What an event says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    /// A record, exactly as appended to the session file.
    Record(Box<Appended>),
    /// Text of a model response as it streams, already redacted.
    TextDelta { op: Op, attempt: u32, text: String },
    /// Reasoning summary text as it streams, already redacted.
    ReasoningDelta { op: Op, attempt: u32, text: String },
    /// The session's spending so far, charged and uncertain.
    Meter(Cost),
    /// What an edit or a command allowed without a prompt is about to do:
    /// screened and bounded as a prompt's display is, shown once the
    /// decision is recorded and before it runs.
    Change { op: Op, display: String },
    /// The mode and the rules in force, as `/permissions` asked.
    Permissions(Permissions),
}

/// The mode and the rules in force.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Permissions {
    /// The mode decisions are taken in.
    pub mode: PermissionMode,
    /// The built-in rules first, then each file's in the order read.
    pub rules: Vec<ListedRule>,
    /// What is wrong with a rules file; while there is any, every command
    /// asks.
    pub problems: Vec<String>,
}

/// One rule as `/permissions` lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ListedRule {
    /// Allow, ask or deny.
    pub decision: Decision,
    /// The command prefix, or what a built-in rule covers.
    pub rule: String,
    /// The file it came from; `None` for a built-in rule.
    pub source: Option<String>,
}

/// The JSON shape of a transient event; its `type` names no record type.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Transient<'a> {
    TextDelta {
        session: SessionId,
        op: Op,
        attempt: u32,
        text: &'a str,
    },
    ReasoningDelta {
        session: SessionId,
        op: Op,
        attempt: u32,
        text: &'a str,
    },
    Meter {
        session: SessionId,
        cost_usd: Cost,
    },
    Permissions {
        session: SessionId,
        permissions: &'a Permissions,
    },
    Change {
        session: SessionId,
        op: Op,
        display: &'a str,
    },
}

impl Event {
    /// Whether the session file holds this event.
    #[must_use]
    pub const fn is_record(&self) -> bool {
        matches!(self.kind, EventKind::Record(_))
    }

    /// The event as one JSON line, without its newline, as headless mode
    /// prints it: a record's line byte for byte as the file holds it, and a
    /// transient event as an object whose `type` no record uses.
    ///
    /// # Errors
    ///
    /// Returns the failure to serialize a transient event.
    pub fn json_line(&self) -> Result<Cow<'_, str>, serde_json::Error> {
        let session = self.session;
        let transient = match &self.kind {
            EventKind::Record(appended) => return Ok(Cow::Borrowed(&appended.line)),
            EventKind::TextDelta { op, attempt, text } => Transient::TextDelta {
                session,
                op: *op,
                attempt: *attempt,
                text,
            },
            EventKind::ReasoningDelta { op, attempt, text } => Transient::ReasoningDelta {
                session,
                op: *op,
                attempt: *attempt,
                text,
            },
            EventKind::Meter(cost_usd) => Transient::Meter {
                session,
                cost_usd: *cost_usd,
            },
            EventKind::Permissions(permissions) => Transient::Permissions {
                session,
                permissions,
            },
            EventKind::Change { op, display } => Transient::Change {
                session,
                op: *op,
                display,
            },
        };
        serde_json::to_string(&transient).map(Cow::Owned)
    }
}

#[cfg(test)]
mod tests;
