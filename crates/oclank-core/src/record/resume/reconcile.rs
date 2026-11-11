//! The reconcile actions: how the user settles an entry resume left. Each is
//! a short sequence of writes, each made only when its record is absent, so
//! a crash at any point leaves a prefix that the next resume completes
//! without asking again, and the same action repeated writes nothing.

use super::{Probe, Processes, ResumedSession, Session, children, probe, settle};
use crate::record::{
    LedgerOverflow, Money, Op, OwnershipSettled, ReconcileEntry, ReconcileKind, Reconciled,
    RecordBody, Replay, SessionId, StopObserved, ToolOperation, ToolState, UndoOutcome, UndoStatus,
    Verdict, WriteError,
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
    /// A write failed; what was written stays, and the entry stays listed.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// The recorded spending passes the range of money.
    #[error(transparent)]
    Ledger(#[from] LedgerOverflow),
}

impl From<children::CompletionError> for ReconcileError {
    fn from(error: children::CompletionError) -> Self {
        match error {
            children::CompletionError::Write(error) => Self::Write(error),
            children::CompletionError::Ledger(error) => Self::Ledger(error),
        }
    }
}

impl ResumedSession {
    /// Settles `entry` by `action`, then folds the records again and drops
    /// the entry from [`ResumedSession::reconcile`]. An entry of a child is
    /// written in the child, and the child's delegate is settled in the root
    /// once nothing of the child is left.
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
        if entry.session == self.session.id() {
            act(&mut self.session, &self.replay, entry, action)?;
        } else if entry.kind == ReconcileKind::Unreadable {
            let Action::Acknowledge { note } = action else {
                return Err(ReconcileError::WrongAction(entry.kind));
            };
            self.acknowledge_unreadable(entry, note)?;
        } else if let Some(child) = self.children.get_mut(&entry.session) {
            act(&mut child.session, &child.replay, entry, action)?;
            // The entry stays listed until the delegate check succeeds too,
            // so a failed write leaves it for the user.
            let listed = self
                .reconcile
                .iter()
                .any(|other| other != entry && other.session == entry.session);
            if child.settle_if_clean(&mut self.session, listed)? {
                self.children.remove(&entry.session);
            }
        } else if self
            .delegate_of(entry.session)
            .is_none_or(|tool| tool.outcome.is_none())
        {
            return Err(ReconcileError::NotFound);
        }
        self.reconcile.retain(|listed| listed != entry);
        self.refold()?;
        Ok(())
    }

    /// Probes the supervisor of an uncertain effect `entry` names, in the
    /// root or a child, before the user chooses. `None` when the operation
    /// started no process, or the entry is not an open uncertain effect, so
    /// no stop is offered.
    #[must_use]
    pub fn probe(&self, entry: &ReconcileEntry, processes: &dyn Processes) -> Option<Probe> {
        if entry.kind != ReconcileKind::UncertainEffect {
            return None;
        }
        let replay = if entry.session == self.session.id() {
            &self.replay
        } else {
            &self.children.get(&entry.session)?.replay
        };
        let tool = replay.operations.tools.get(&entry.op?)?;
        if tool.is_read_candidate() {
            return None;
        }
        let started = tool.process.as_ref()?;
        (tool.state() == ToolState::Uncertain).then(|| probe(processes, &started.supervisor))
    }

    /// Settles every listed entry in order as headless `--reconcile` does:
    /// `verdict` on every uncertain effect, root or child, an acknowledgement
    /// of every ownership entry and every unreadable child, and abandonment
    /// of every open undo, each with the flag text as its note. It never
    /// probes or signals.
    ///
    /// # Errors
    ///
    /// Returns the first [`ReconcileError`]; the entries settled before it
    /// stay settled, and the rest stay listed.
    pub fn reconcile_all(&mut self, verdict: Verdict) -> Result<(), ReconcileError> {
        let note = match verdict {
            Verdict::Done => "--reconcile done",
            Verdict::Failed => "--reconcile failed",
        };
        for entry in self.reconcile.clone() {
            let action = match entry.kind {
                ReconcileKind::UncertainEffect => Action::Verdict {
                    verdict,
                    note,
                    stop: None,
                },
                ReconcileKind::Ownership | ReconcileKind::Unreadable => {
                    Action::Acknowledge { note }
                }
                ReconcileKind::Undo => Action::Abandon,
            };
            self.reconcile(&entry, action)?;
        }
        Ok(())
    }

    /// The delegate in the root that spawned `child`.
    fn delegate_of(&self, child: SessionId) -> Option<&ToolOperation> {
        self.replay
            .operations
            .tools
            .values()
            .find(|tool| tool.child() == Some(child))
    }

    /// Settles the delegate of a child whose records cannot be read with an
    /// `unreadable` envelope that keeps its whole cap uncertain; nothing is
    /// written in the child, and it is never read again. Only an entry resume
    /// listed may do this, so a readable child is never settled this way.
    fn acknowledge_unreadable(
        &mut self,
        entry: &ReconcileEntry,
        note: &str,
    ) -> Result<(), ReconcileError> {
        let tool = self
            .delegate_of(entry.session)
            .ok_or(ReconcileError::NotFound)?;
        if tool.outcome.is_some() {
            return Ok(());
        }
        if !self.reconcile.contains(entry) {
            return Err(ReconcileError::NotFound);
        }
        let op = tool.call.op;
        let cap = tool
            .intent
            .as_ref()
            .and_then(|intent| intent.child_budget_usd.flatten())
            .unwrap_or(Money::ZERO);
        let outcome = settle::unreadable(op, entry.session, cap, note);
        self.session.push(RecordBody::ToolOutcome(outcome))?;
        Ok(())
    }
}

/// Applies `action` to an entry of `session`, whose fold is `replay`.
fn act(
    session: &mut Session,
    replay: &Replay,
    entry: &ReconcileEntry,
    action: Action<'_>,
) -> Result<(), ReconcileError> {
    let op = entry.op.ok_or(ReconcileError::NotFound)?;
    match (entry.kind, action) {
        (
            ReconcileKind::UncertainEffect,
            Action::Verdict {
                verdict,
                note,
                stop,
            },
        ) => give_verdict(session, replay, op, verdict, note, stop),
        (ReconcileKind::Ownership, Action::Acknowledge { note }) => {
            acknowledge(session, replay, op, note)
        }
        (ReconcileKind::Undo, Action::Abandon) => abandon(session, replay, op),
        (kind, _) => Err(ReconcileError::WrongAction(kind)),
    }
}

fn give_verdict(
    session: &mut Session,
    replay: &Replay,
    op: Op,
    verdict: Verdict,
    note: &str,
    stop: Option<StopObserved>,
) -> Result<(), ReconcileError> {
    let tool = replay
        .operations
        .tools
        .get(&op)
        .ok_or(ReconcileError::NotFound)?;
    if tool.is_read_candidate() && stop.is_some() {
        return Err(ReconcileError::WrongAction(ReconcileKind::UncertainEffect));
    }
    let outcome = match tool.state() {
        ToolState::Uncertain => {
            let written = session.push(RecordBody::Reconciled(Reconciled {
                op,
                verdict: Some(verdict),
                note: note.to_owned(),
                ownership: OwnershipSettled::Resolved,
                stop,
            }))?;
            // The outcome is composed from the note as recorded, after
            // redaction, as a resume after a cut here would compose it.
            match &written.body {
                RecordBody::Reconciled(reconciled) => settle::settled(reconciled),
                _ => return Err(ReconcileError::NotFound),
            }
        }
        // A cut after the verdict: its outcome is all that is left.
        ToolState::ReconciledWithoutOutcome => match &tool.reconciled {
            Some(reconciled) => settle::settled(reconciled),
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
    session.push(RecordBody::ToolOutcome(outcome))?;
    Ok(())
}

fn acknowledge(
    session: &mut Session,
    replay: &Replay,
    op: Op,
    note: &str,
) -> Result<(), ReconcileError> {
    let tool = replay
        .operations
        .tools
        .get(&op)
        .ok_or(ReconcileError::NotFound)?;
    match tool.state() {
        ToolState::OwnershipUnknown => {
            session.push(RecordBody::Reconciled(Reconciled {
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
fn abandon(session: &mut Session, replay: &Replay, op: Op) -> Result<(), ReconcileError> {
    let undo = replay
        .operations
        .undos
        .get(&op)
        .ok_or(ReconcileError::NotFound)?;
    if undo.outcome.is_none() {
        session.push(RecordBody::UndoOutcome(UndoOutcome {
            op,
            status: UndoStatus::Abandoned,
            restored: Vec::new(),
            deleted: Vec::new(),
            refused: Vec::new(),
        }))?;
    }
    Ok(())
}
