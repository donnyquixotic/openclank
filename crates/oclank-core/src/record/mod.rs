//! The durable session record.
//!
//! One append-only stream of JSON lines per session is the source of truth
//! for everything the engine did: the screen and headless output are views of
//! it, and resume rebuilds the engine from it alone. This module holds the
//! vocabulary of that stream, and field names here are stable identifiers.

mod compaction;
mod request;
mod session;
mod tool;
mod types;
mod undo;

pub use compaction::*;
pub use request::*;
pub use session::*;
pub use tool::*;
pub use types::*;
pub use undo::*;

use serde::{Deserialize, Serialize};

/// The schema this build writes.
pub const SCHEMA: u32 = 1;

/// The longest line a segment may hold, in bytes.
pub const MAX_LINE_BYTES: usize = 256 * 1024;

/// The longest string field a record may hold inline, in bytes.
pub const MAX_INLINE_BYTES: usize = 64 * 1024;

/// One line of a session segment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The record's position in the session; the only ordering authority.
    pub seq: Seq,
    /// When it was written, RFC 3339 UTC with milliseconds; informational.
    pub at: String,
    /// The type and its fields.
    #[serde(flatten)]
    pub body: RecordBody,
    /// Whether presentation text was changed by the redactor.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub redacted: bool,
}

/// A record's type and fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecordBody {
    /// The first line of a segment.
    Header(Header),
    /// The last line of a segment before rotation.
    SegmentClosed(SegmentClosed),
    /// A torn tail was removed.
    Repair(Repair),
    /// Resume finished its automatic writes.
    Resumed(Resumed),
    /// The last record of a clean exit.
    Shutdown(Shutdown),
    /// An engine error the user saw.
    Error(EngineError),
    /// The session title.
    Title(Title),
    /// A permission policy snapshot.
    Policy(Policy),
    /// A model bindings snapshot.
    Bindings(Bindings),
    /// A turn started.
    TurnStarted(TurnStarted),
    /// A turn ended.
    TurnFinished(TurnFinished),
    /// User input arrived.
    UserInput(UserInput),
    /// A slash command was issued.
    Command(Command),
    /// A request attempt's reservation.
    RequestReserved(RequestReserved),
    /// What a request attempt came to.
    RequestOutcome(RequestOutcome),
    /// What a model attempt produced.
    ModelOutput(ModelOutput),
    /// A tool call entered the engine.
    ToolCall(ToolCall),
    /// The engine evaluated a call.
    PermissionDecided(PermissionDecided),
    /// An approval prompt was shown.
    ApprovalRequested(ApprovalRequested),
    /// An approval prompt was answered.
    ApprovalAnswered(ApprovalAnswered),
    /// An effect is about to happen.
    ToolIntent(ToolIntent),
    /// The supervisor reported its spawn.
    ProcessStarted(ProcessStarted),
    /// A tool operation ended.
    ToolOutcome(ToolOutcome),
    /// The user settled an open operation.
    Reconciled(Reconciled),
    /// A git tree of the worktree.
    Checkpoint(Checkpoint),
    /// An undo is about to change files.
    UndoIntent(UndoIntent),
    /// An undo ended.
    UndoOutcome(UndoOutcome),
    /// A compaction attempt began.
    CompactionStarted(CompactionStarted),
    /// A compaction produced usable headroom.
    Compaction(Compaction),
    /// A compaction attempt failed.
    CompactionFailed(CompactionFailed),
}

impl RecordBody {
    /// Whether this record is synced as soon as it is written.
    ///
    /// Every other record becomes durable no later than the next synced
    /// record, because a sync covers everything before it in the file. The
    /// match is exhaustive so that a new record type has to choose.
    #[must_use]
    pub const fn syncs_immediately(&self) -> bool {
        match self {
            Self::Header(_)
            | Self::SegmentClosed(_)
            | Self::Repair(_)
            | Self::UserInput(_)
            | Self::Policy(_)
            | Self::Bindings(_)
            | Self::ApprovalAnswered(_)
            | Self::ToolIntent(_)
            | Self::ProcessStarted(_)
            | Self::RequestReserved(_)
            | Self::Checkpoint(_)
            | Self::UndoIntent(_)
            | Self::UndoOutcome(_)
            | Self::CompactionStarted(_)
            | Self::Compaction(_)
            | Self::Reconciled(_)
            | Self::Resumed(_)
            | Self::TurnStarted(_)
            | Self::TurnFinished(_)
            | Self::Shutdown(_) => true,
            Self::Error(_)
            | Self::Title(_)
            | Self::Command(_)
            | Self::RequestOutcome(_)
            | Self::ModelOutput(_)
            | Self::ToolCall(_)
            | Self::PermissionDecided(_)
            | Self::ApprovalRequested(_)
            | Self::ToolOutcome(_)
            | Self::CompactionFailed(_) => false,
        }
    }
}

#[cfg(test)]
mod tests;
