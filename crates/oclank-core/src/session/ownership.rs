//! Root process ownership is acknowledged durably before another turn can start.

use super::admit::Ran;
use super::commands::Refusal;
use super::{Session, SessionError, error_message};
use crate::record::{
    EngineError, Op, Ownership, OwnershipSettled, Reconciled, RecordBody, Replay, ToolOutcome,
    ToolState,
};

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
        Ok(!self.grant_pending() && !replay.queued_inputs.is_empty() && pending(&replay).is_none())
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

impl Session {
    /// Records a command outcome after its caller has released the supervisor.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "The process backend is not connected to sessions")
    )]
    pub(super) fn finish_process(&mut self, outcome: ToolOutcome) -> Result<Ran, SessionError> {
        let unknown = outcome
            .process
            .is_some_and(|process| process.ownership == Ownership::Unknown);
        let op = outcome.op;
        self.append(RecordBody::ToolOutcome(outcome))?;
        if !unknown {
            return Ok(Ran::Finished);
        }
        self.hold_ownership(op)?;
        Ok(Ran::Ownership)
    }

    /// Holds further effects after a released command reports unknown tree ownership.
    pub(super) fn hold_ownership(&mut self, op: Op) -> Result<(), SessionError> {
        self.set_source_activity(crate::permissions::source_load::Activity::Active);
        self.append(RecordBody::Error(EngineError {
            class: "ownership".into(),
            message: error_message(&self.redactor, "A process started by this command may still be running. Acknowledge it to continue."),
            op: Some(op),
        }))?;
        Ok(())
    }
}
