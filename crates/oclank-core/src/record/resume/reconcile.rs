//! The reconcile actions: how the user settles an entry resume left. Each is
//! a short sequence of writes, each made only when its record is absent, so
//! a crash at any point leaves a prefix that the next resume completes
//! without asking again, and the same action repeated writes nothing.

use super::{ResumedSession, settle};
use crate::record::{
    LedgerOverflow, Op, OwnershipSettled, Payloads, ReconcileEntry, ReconcileKind, Reconciled,
    RecordBody, Replay, StopObserved, ToolState, UndoOutcome, UndoStatus, Verdict, WriteError,
};

/// The longest note a verdict or acknowledgement may carry, in bytes.
pub const MAX_NOTE_BYTES: usize = 4 * 1024;

/// What the user chose for one entry. A note holds at most
/// [`MAX_NOTE_BYTES`] and may be empty.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action<'a> {
    /// Settles an uncertain effect as done or failed.
    Verdict {
        verdict: Verdict,
        note: &'a str,
        /// What a stop of the supervisor showed, when the user asked for one.
        stop: Option<StopObserved>,
    },
    /// Accepts unresolved ownership of an operation that has its outcome.
    Acknowledge { note: &'a str },
    /// Gives up an undo a crash cut, touching no file.
    Abandon,
}

/// Why an action was not taken; nothing was written unless it says so.
#[derive(Debug, thiserror::Error)]
pub enum ReconcileError {
    /// The note passes [`MAX_NOTE_BYTES`].
    #[error("a note holds at most {MAX_NOTE_BYTES} bytes")]
    NoteTooLong,
    /// The action does not settle an entry of this kind.
    #[error("that action does not settle a {0:?} entry")]
    WrongAction(ReconcileKind),
    /// The entry names no operation open in this session.
    #[error("no such open operation")]
    NotFound,
    /// The entry belongs to a child session.
    #[error("the entries of a child session are settled through its delegate")]
    ChildEntry,
    /// A write failed; what was written stays, and the entry stays listed.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// The recorded spending passes the range of money.
    #[error(transparent)]
    Ledger(#[from] LedgerOverflow),
}

impl ResumedSession {
    /// Settles `entry` by `action`, then folds the records again and drops
    /// the entry from [`ResumedSession::reconcile`].
    ///
    /// # Errors
    ///
    /// Returns [`ReconcileError`]. A refused action writes nothing; a failed
    /// write leaves what was written, which the same action or a later
    /// resume completes.
    pub fn reconcile(
        &mut self,
        entry: &ReconcileEntry,
        action: Action<'_>,
    ) -> Result<(), ReconcileError> {
        if let Action::Verdict { note, .. } | Action::Acknowledge { note } = action
            && note.len() > MAX_NOTE_BYTES
        {
            return Err(ReconcileError::NoteTooLong);
        }
        if entry.session != self.id {
            return Err(ReconcileError::ChildEntry);
        }
        let op = entry.op.ok_or(ReconcileError::NotFound)?;
        match (entry.kind, action) {
            (
                ReconcileKind::UncertainEffect,
                Action::Verdict {
                    verdict,
                    note,
                    stop,
                },
            ) => self.give_verdict(op, verdict, note, stop)?,
            (ReconcileKind::Ownership, Action::Acknowledge { note }) => {
                self.acknowledge(op, note)?;
            }
            (ReconcileKind::Undo, Action::Abandon) => self.abandon(op)?,
            (kind, _) => return Err(ReconcileError::WrongAction(kind)),
        }
        self.replay = Replay::fold(
            &self.records,
            &Payloads::new(self.effects.as_ref(), &self.layout),
        )?;
        self.reconcile.retain(|listed| listed != entry);
        Ok(())
    }

    fn give_verdict(
        &mut self,
        op: Op,
        verdict: Verdict,
        note: &str,
        stop: Option<StopObserved>,
    ) -> Result<(), ReconcileError> {
        let tool = self
            .replay
            .operations
            .tools
            .get(&op)
            .ok_or(ReconcileError::NotFound)?;
        let reconciled = match tool.state() {
            ToolState::Uncertain => {
                let written = self.push(RecordBody::Reconciled(Reconciled {
                    op,
                    verdict: Some(verdict),
                    note: note.to_owned(),
                    ownership: OwnershipSettled::Resolved,
                    stop,
                }))?;
                // The outcome is composed from the note as recorded, after
                // redaction, as a resume after a cut here would compose it.
                match &written.body {
                    RecordBody::Reconciled(reconciled) => reconciled.clone(),
                    _ => return Err(ReconcileError::NotFound),
                }
            }
            // A cut after the verdict: its outcome is all that is left.
            ToolState::ReconciledWithoutOutcome => match &tool.reconciled {
                Some(reconciled) => reconciled.clone(),
                None => return Err(ReconcileError::NotFound),
            },
            ToolState::Settled => return Ok(()),
            ToolState::NotEvaluated
            | ToolState::Denied
            | ToolState::NotPrompted
            | ToolState::AwaitingApproval
            | ToolState::Refused
            | ToolState::Expired
            | ToolState::NotStarted
            | ToolState::OwnershipUnknown => {
                return Err(ReconcileError::WrongAction(ReconcileKind::UncertainEffect));
            }
        };
        self.push(RecordBody::ToolOutcome(settle::settled(&reconciled)))?;
        Ok(())
    }

    fn acknowledge(&mut self, op: Op, note: &str) -> Result<(), ReconcileError> {
        let tool = self
            .replay
            .operations
            .tools
            .get(&op)
            .ok_or(ReconcileError::NotFound)?;
        match tool.state() {
            ToolState::OwnershipUnknown => {
                self.push(RecordBody::Reconciled(Reconciled {
                    op,
                    verdict: None,
                    note: note.to_owned(),
                    ownership: OwnershipSettled::Resolved,
                    stop: None,
                }))?;
                Ok(())
            }
            ToolState::Settled => Ok(()),
            ToolState::NotEvaluated
            | ToolState::Denied
            | ToolState::NotPrompted
            | ToolState::AwaitingApproval
            | ToolState::Refused
            | ToolState::Expired
            | ToolState::NotStarted
            | ToolState::Uncertain
            | ToolState::ReconciledWithoutOutcome => {
                Err(ReconcileError::WrongAction(ReconcileKind::Ownership))
            }
        }
    }

    /// Writes `undo_outcome {abandoned}` with empty lists: the worktree stays
    /// as the crash left it, and the intent lists the paths to inspect.
    fn abandon(&mut self, op: Op) -> Result<(), ReconcileError> {
        let undo = self
            .replay
            .operations
            .undos
            .get(&op)
            .ok_or(ReconcileError::NotFound)?;
        if undo.outcome.is_none() {
            self.push(RecordBody::UndoOutcome(UndoOutcome {
                op,
                status: UndoStatus::Abandoned,
                restored: Vec::new(),
                deleted: Vec::new(),
                refused: Vec::new(),
            }))?;
        }
        Ok(())
    }
}
