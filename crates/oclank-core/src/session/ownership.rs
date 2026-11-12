//! Root process ownership is acknowledged durably before another turn can start.

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::record::{Op, OwnershipSettled, Reconciled, RecordBody, Replay, ToolState};

/// The first root operation whose completed process ownership remains unresolved.
pub(super) fn pending(replay: &Replay) -> Option<Op> {
    replay
        .operations
        .tools
        .iter()
        .find_map(|(op, tool)| (tool.state() == ToolState::OwnershipUnknown).then_some(*op))
}

impl Session {
    /// Whether queued input can start a turn without an ownership acknowledgement.
    pub(super) fn ready(&self) -> Result<bool, SessionError> {
        let replay = self.fold()?;
        Ok(!replay.queued_inputs.is_empty() && pending(&replay).is_none())
    }

    /// Resolves only a completed root operation's unknown ownership, never its effect.
    pub(super) fn acknowledge(&mut self, op: Op) -> Result<(), SessionError> {
        if self
            .fold()?
            .operations
            .tools
            .get(&op)
            .is_none_or(|tool| tool.state() != ToolState::OwnershipUnknown)
        {
            return self.refuse(
                Refusal::Answer,
                "no ownership acknowledgement is pending for this operation",
            );
        }
        self.append(RecordBody::Reconciled(Reconciled {
            op,
            verdict: None,
            note: String::new(),
            ownership: OwnershipSettled::Resolved,
            stop: None,
        }))?;
        Ok(())
    }
}
