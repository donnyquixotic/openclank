//! The durable session record.
//!
//! One append-only stream of JSON lines per session is the source of truth
//! for everything the engine did: the screen and headless output are views of
//! it, and resume rebuilds the engine from it alone. This module holds the
//! vocabulary of that stream, and field names here are stable identifiers.

#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod compaction;
mod decode;
mod durable;
mod effects;
mod fields;
mod git_identity;
mod git_query;
mod hash;
mod layout;
mod model_call;
mod offering;
mod policy;
mod read_identity;
#[expect(
    missing_docs,
    reason = "plain file-state fields: names carry the meaning"
)]
mod read_intent;
mod reader;
mod repair;
mod replay;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod request;
mod resume;
mod segments;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod session;
#[cfg(test)]
pub(crate) mod sim;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod tool;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod types;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod undo;
mod writer;

pub use compaction::*;
pub use durable::{DirectoryEffects, create_dir_durably};
pub use effects::*;
pub use git_identity::{GitDirectories, IdentityPathError, MAX_IDENTITY_PATH_BYTES};
pub use git_query::GitQueryIdentityError;
pub(crate) use hash::intent_hash;
pub use layout::Layout;
pub use offering::{
    MAX_OFFERED_TOOL_NAME_BYTES, MAX_OFFERED_TOOLS_BYTES, OfferedTools, OfferedToolsError,
};
pub use policy::{MAX_POLICY_LIST_BYTES, PolicyTooLarge};
pub use read_identity::ReadIdentityErrorKind;
pub use read_intent::{AfterImage, ReadExecution};
pub use reader::{OpenError, Opened, open};
pub use replay::{
    Attempt, CompactionOperation, Ledger, LedgerOverflow, Operations, Payloads, Replay,
    ToolOperation, ToolState, UncalledToolUse, UndoOperation,
};
pub use request::*;
pub(crate) use resume::has_unclosed;
pub use resume::{
    Action, BoundSupervisor, GitUpgradeError, GrantClosure, GrantStores, Grants, Inspected,
    Inspector, MAX_NOTE_BYTES, PendingGrant, PolicyPublicationError, Probe, ProcessHandle,
    Processes, ReconcileDetails, ReconcileError, ResumeError, ResumedSession, STOP_WAIT, Stored,
    Unbound, probe, resume, resume_with_stores,
};
pub use session::*;
pub use tool::*;
pub use types::*;
pub use undo::*;
pub use writer::{
    Appended, CaptureFailures, CaptureOutcomeError, CaptureOutcomeErrorKind,
    CapturePublicationFailure, CapturePublicationStage, CapturePublishError, CaptureResultError,
    CapturedAppended, NewSession, OutputInfo, OutputReadError, OutputReader, OutputStream,
    OutputView, PublishedCapture, PublishedInfo, ReservedCapture, WriteError, Writer,
};

use serde::{Deserialize, Serialize};

/// The schema this build writes.
pub const SCHEMA: u32 = 1;

/// The longest line a segment may hold, in bytes.
pub const MAX_LINE_BYTES: usize = 256 * 1024;

/// The longest string field a record may hold inline, in bytes.
pub const MAX_INLINE_BYTES: usize = 64 * 1024;

/// The most JSON a list in `resumed` or in `turn_started` may hold: three of
/// them stay inside the line bound with room for the rest of the record.
const LIST_BUDGET: usize = MAX_LINE_BYTES / 4;

/// How many leading items of a record's list fit its bound as JSON.
pub(crate) fn fitting<T: Serialize>(items: &[T]) -> usize {
    // Each item counts its own bytes and the comma or bracket after it; this
    // one is the opening bracket.
    let mut used = 1_usize;
    items
        .iter()
        .take_while(|item| {
            // An item that cannot be measured is counted as left out.
            let len = serde_json::to_vec(item).map_or(usize::MAX, |json| json.len() + 1);
            used = used.saturating_add(len);
            used <= LIST_BUDGET
        })
        .count()
}

/// Retains presence while `T` determines whether null is a valid value.
fn present_value<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// One line of a session segment.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The only ordering authority.
    pub seq: Seq,
    /// RFC 3339 UTC with milliseconds; informational, and may move backwards.
    pub at: String,
    #[serde(flatten)]
    pub body: RecordBody,
    /// Whether the redactor changed presentation text.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub redacted: bool,
}

/// A record's type and fields.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RecordBody {
    Header(Header),
    SegmentClosed(SegmentClosed),
    Repair(Repair),
    Resumed(Resumed),
    Shutdown(Shutdown),
    Error(EngineError),
    Title(Title),
    Policy(Policy),
    Bindings(Bindings),
    TurnStarted(TurnStarted),
    TurnFinished(TurnFinished),
    UserInput(UserInput),
    Command(Command),
    RequestReserved(RequestReserved),
    RequestOutcome(RequestOutcome),
    ModelOutput(ModelOutput),
    ToolCall(ToolCall),
    PermissionDecided(PermissionDecided),
    ApprovalRequested(ApprovalRequested),
    ApprovalAnswered(ApprovalAnswered),
    ToolIntent(ToolIntent),
    ProcessStarted(ProcessStarted),
    ToolOutcome(ToolOutcome),
    Reconciled(Reconciled),
    Checkpoint(Checkpoint),
    UndoIntent(UndoIntent),
    UndoOutcome(UndoOutcome),
    CompactionStarted(CompactionStarted),
    Compaction(Compaction),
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
