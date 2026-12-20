//! The session record.
//!
//! Each session is one JSON-lines file in the data directory, and every line
//! carries the id of the session it belongs to. The file is the source of
//! truth: the screen and headless output are views of it, and resume
//! rebuilds the conversation from it alone. A command's or an edit's intent
//! is synced before it runs, so a crash never leaves an effect that the
//! records do not mention. Field names here are stable identifiers.

mod conversation;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod request;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod session;
mod store;
mod time;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod tool;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod types;

pub use conversation::{Conversation, Cut, CutAt, OpenCall, SpendingOverflow, since_fork};
pub use request::*;
pub use session::*;
pub use store::{
    Appended, Listed, OpenError, Opened, StoreError, Writer, claimed, fork, held, last_input, list,
    open, read, take_over,
};
pub use time::timestamp;
pub use tool::*;
pub use types::*;

use serde::{Deserialize, Serialize};

/// The schema this build writes and reads; a file in any other is refused.
/// It changes only when an existing record changes meaning: adding a record
/// type keeps it, so the sessions written before stay readable.
pub const SCHEMA: u32 = 8;

/// One line of a session file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The line's position in the file, from 1.
    pub seq: Seq,
    /// The session the line belongs to.
    pub session: SessionId,
    /// RFC 3339 UTC with milliseconds; informational, and may move
    /// backwards.
    pub at: String,
    /// The record's type and fields.
    #[serde(flatten)]
    pub body: RecordBody,
}

/// A record's type and fields.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecordBody {
    Header(Header),
    Repair(Repair),
    /// The session was opened again; the records after it continue it.
    Resumed,
    Shutdown(Shutdown),
    Error(EngineError),
    Mode(ModeSet),
    Model(ModelSet),
    UserInput(UserInput),
    InputReturned(InputReturned),
    InputDelivered(InputDelivered),
    SkillLoaded(SkillLoaded),
    FileAttached(FileAttached),
    ImageAttached(ImageAttached),
    CommandStarted(CommandStarted),
    CommandRan(CommandRan),
    TurnStarted(TurnStarted),
    TurnFinished(TurnFinished),
    RequestStarted(RequestStarted),
    RequestOutcome(RequestOutcome),
    ModelOutput(ModelOutput),
    Compacted(Compacted),
    CompactedInTurn(CompactedInTurn),
    FileBefore(FileBefore),
    TurnFiles(TurnFiles),
    Undone(Undone),
    Delegated(Delegated),
    AgentReport(AgentReport),
    BackgroundCommandEnded(BackgroundCommandEnded),
    ApplyStarted(ApplyStarted),
    Applied(Applied),
    ApplyFailed(ApplyFailed),
    Discarded(Discarded),
    ChildOf(ChildOf),
    ToolCall(ToolCall),
    ApprovalRequested(ApprovalRequested),
    ApprovalAnswered(ApprovalAnswered),
    ToolIntent(ToolIntent),
    ToolOutcome(ToolOutcome),
    Goal(Goal),
    HookRan(HookRan),
}

#[cfg(test)]
mod tests;
