//! The boundary between the engine and a front-end: the commands a front-end
//! sends and the events the engine emits. A record event carries the line
//! the writer wrote, so the session file, the screen and headless output are
//! three views of one stream; the transient events (text and reasoning as
//! they stream, the spending meter and the change an allowed edit makes)
//! are never persisted.

#[expect(
    missing_docs,
    reason = "Transient menu fields and answer variants name their values; the boundary is documented"
)]
mod shell;
pub use shell::{ShellAnswer, ShellMenu, ShellPromptId};

mod permissions;
pub use permissions::{PermissionEvent, PermissionPromptId};

use std::borrow::Cow;
use std::path::PathBuf;

use serde::Serialize;

use crate::record::{Appended, Binding, Cost, InputSource, Op, PermissionMode, SessionId};

/// What a front-end asks the engine to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Input from the user, delivered at the next turn start; recorded as
    /// queued when it arrives while a turn runs.
    Submit(Submission),
    /// The user's answer to the edit approval for `op`; commands carry a stage token.
    Answer { op: Op, answer: PromptAnswer },
    /// Answers one exact stage of a command approval.
    AnswerShell {
        id: ShellPromptId,
        answer: ShellAnswer,
    },
    /// Acknowledges unresolved process ownership for a root-session operation.
    Acknowledge { op: Op },
    /// Cancels the current step and ends the turn.
    Cancel,
    /// Binds the session model from the next turn on.
    SetModel(Binding),
    /// Changes the permission mode; a deny applies at once, the rest from
    /// the next turn.
    SetMode(PermissionMode),
    /// Reloads the fixed selected policy sources through the root publication path.
    ReloadPermissions,
    /// Answers the exact displayed source comparison, independently of an operation.
    AnswerPermissions {
        id: PermissionPromptId,
        accepted: bool,
    },
    /// Compacts the conversation, opening a new compaction episode.
    Compact,
    /// Ends the session cleanly.
    Quit,
}

/// One input from the user, before the engine resolves its attachments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submission {
    pub text: String,
    /// Files and directories whose contents go with the text.
    pub attachments: Vec<PathBuf>,
    /// Images, whose bytes are snapshotted when the input is recorded.
    pub images: Vec<PathBuf>,
    pub source: InputSource,
}

/// What a user can answer at an approval prompt; expiry is the engine's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptAnswer {
    Yes,
    No,
    /// Yes, and a rule that allows calls like this one from now on; never
    /// offered for an edit.
    Always,
    /// Yes, and what the prompt names is allowed without asking for the rest
    /// of the session.
    ForSession,
}

/// Something the engine emits, in the session it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub session: SessionId,
    /// 0 for the root session, 1 for a child it delegated to, so a
    /// front-end can indent a child's events.
    pub depth: u8,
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
    /// What an edit allowed without a prompt is about to change: screened
    /// and bounded as a prompt's display is, shown once the decision is
    /// recorded and before the change is installed.
    Change { op: Op, display: String },
    /// Source reload progress; no event grants authority before durable publication.
    Permissions(PermissionEvent),
    /// Screened command consent, with no durable `Always` answer until rule acceptance.
    ShellPrompt { id: ShellPromptId, menu: ShellMenu },
}

/// The JSON shape of a transient event; its `type` names no record type.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Transient<'a> {
    ShellPrompt {
        session: SessionId,
        depth: u8,
        id: ShellPromptId,
        menu: &'a ShellMenu,
    },
    TextDelta {
        session: SessionId,
        depth: u8,
        op: Op,
        attempt: u32,
        text: &'a str,
    },
    ReasoningDelta {
        session: SessionId,
        depth: u8,
        op: Op,
        attempt: u32,
        text: &'a str,
    },
    Meter {
        session: SessionId,
        depth: u8,
        cost_usd: Cost,
    },
    Permissions {
        session: SessionId,
        depth: u8,
        event: &'a PermissionEvent,
    },
    Change {
        session: SessionId,
        depth: u8,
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
        let (session, depth) = (self.session, self.depth);
        let transient = match &self.kind {
            EventKind::Record(appended) => return Ok(Cow::Borrowed(&appended.line)),
            EventKind::TextDelta { op, attempt, text } => Transient::TextDelta {
                session,
                depth,
                op: *op,
                attempt: *attempt,
                text,
            },
            EventKind::ReasoningDelta { op, attempt, text } => Transient::ReasoningDelta {
                session,
                depth,
                op: *op,
                attempt: *attempt,
                text,
            },
            EventKind::Meter(cost_usd) => Transient::Meter {
                session,
                depth,
                cost_usd: *cost_usd,
            },
            EventKind::ShellPrompt { id, menu } => Transient::ShellPrompt {
                session,
                depth,
                id: *id,
                menu,
            },
            EventKind::Permissions(event) => Transient::Permissions {
                session,
                depth,
                event,
            },
            EventKind::Change { op, display } => Transient::Change {
                session,
                depth,
                op: *op,
                display,
            },
        };
        serde_json::to_string(&transient).map(Cow::Owned)
    }
}

#[cfg(test)]
mod tests;
