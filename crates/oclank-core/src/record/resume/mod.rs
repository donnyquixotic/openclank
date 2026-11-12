//! Resuming a session: settling what a crash left open, without redoing it.
//!
//! Resume executes nothing, sends nothing and spends nothing. It writes each
//! automatic transition of the record contract exactly once and returns what
//! only the user can settle. It writes no policy: the authority a resumed
//! session runs under comes from the configuration sources, as at session
//! start, never from a record. Because every settlement is decided from the
//! records alone, running resume again after a crash at any point settles
//! nothing twice.

mod children;
mod details;
mod edit;
mod grant_stores;
mod grants;
mod policy;
mod probe;
mod read_proof;
mod reconcile;
mod settle;
mod upgrade;

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;

use super::{
    Cost, Effects, Layout, LedgerOverflow, Omitted, OpenError, Opened, Purpose, ReconcileEntry,
    Record, RecordBody, Replay, Resumed, Seq, SessionId, TurnEnd, TurnFinished, Usage, WriteError,
    Writer, fitting, open,
};
use children::{OpenChild, Recovery};

use crate::record::replay::Payloads;
use crate::redact::Redactor;
pub use details::ReconcileDetails;
pub use edit::Inspected;
pub use grant_stores::GrantStores;
pub(crate) use grants::has_unclosed;
pub use grants::{GrantClosure, Grants, PendingGrant, Stored};
pub use policy::PolicyPublicationError;
pub use probe::{BoundSupervisor, Probe, ProcessHandle, Processes, STOP_WAIT, Unbound, probe};
pub use reconcile::{Action, MAX_NOTE_BYTES, ReconcileError};
pub use upgrade::GitUpgradeError;

/// Looks at the path an edit or a write recorded when a crash cut it after
/// its intent, so resume can tell whether the change was applied.
pub trait Inspector {
    /// What the stored spelling `path`, relative to the owning session's recorded
    /// `worktree`, names now, walked without following links; nothing is changed.
    fn inspect(&self, worktree: &str, path: &str) -> Inspected;
}

/// A session resumed and ready for the user.
pub struct ResumedSession {
    /// Successful recovery operations refold replay from these exact records.
    session: Session,
    /// The state after settlement, which is what a model is sent.
    pub replay: Replay,
    /// What the user must settle before anything continues.
    pub reconcile: Vec<ReconcileEntry>,
    /// Whether a torn tail was removed on open.
    pub repaired: bool,
    /// The `always` answers whose rules this resume stored or declined,
    /// which the session-start path closes with `policy {from_answer}`.
    pub grants: Vec<GrantClosure>,
    /// The `always` answers whose rules could not be shown durable, which
    /// stay open and are named to the user.
    pub pending_grants: Vec<PendingGrant>,
    /// The children of open delegates, held under their locks until each
    /// delegate's outcome exists.
    children: BTreeMap<SessionId, OpenChild>,
    automatic_closures: usize,
}

impl ResumedSession {
    /// Outcomes written automatically by this recovery, including its children.
    #[must_use]
    pub const fn automatic_closures(&self) -> usize {
        self.automatic_closures
    }

    /// The writer, for what it reports: its position and any damage.
    #[must_use]
    pub const fn writer(&self) -> &Writer {
        &self.session.writer
    }

    /// Appends a record and folds the records again, so `replay` and every
    /// later reconcile action see it.
    ///
    /// # Errors
    ///
    /// Returns [`ResumeError::Write`]: a refused credential in executable
    /// text writes nothing, while a damaged writer may have written part of
    /// the record, appends nothing further, and the session must be resumed
    /// again. Returns [`ResumeError::Ledger`] when the fold passes the range
    /// of money.
    pub fn append(&mut self, body: RecordBody) -> Result<Seq, ResumeError> {
        let seq = self.session.append(body)?;
        self.refold()?;
        Ok(seq)
    }

    /// Makes root and retained-child records written so far durable.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Damaged`] when the sync fails.
    pub fn sync_pending(&mut self) -> Result<(), WriteError> {
        for child in self.children.values_mut() {
            child.session.writer.sync_pending()?;
        }
        self.session.writer.sync_pending()
    }

    /// Hands the writer to the engine, which continues the session. The
    /// children of open delegates are released.
    #[must_use]
    pub fn into_writer(self) -> Writer {
        self.session.writer
    }

    fn refold(&mut self) -> Result<(), LedgerOverflow> {
        self.replay = Replay::fold(&self.session.records, &self.session.writer.payloads())?;
        Ok(())
    }
}

/// Why a session could not be resumed.
#[derive(Debug, thiserror::Error)]
pub enum ResumeError {
    /// The session could not be opened; nothing was settled.
    #[error(transparent)]
    Open(#[from] OpenError),
    /// A settlement could not be written; a later resume continues it.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// The recorded spending passes the range of money.
    #[error(transparent)]
    Ledger(#[from] LedgerOverflow),
}

/// The open session and the records written so far, kept together so that
/// what resume returns is folded from exactly what is on disk.
struct Session {
    writer: Writer,
    records: Vec<Record>,
}

impl Session {
    const fn id(&self) -> SessionId {
        self.writer.session()
    }

    fn append(&mut self, body: RecordBody) -> Result<Seq, WriteError> {
        Ok(self.push(body)?.seq)
    }

    /// Appends a record and returns it as written, redacted.
    fn push(&mut self, body: RecordBody) -> Result<&Record, WriteError> {
        let appended = self.writer.append(body)?;
        self.records.push(appended.record);
        Ok(&self.records[self.records.len() - 1])
    }
}

/// Resumes the session in `layout`.
///
/// # Errors
///
/// Returns [`ResumeError`]. Whatever was written before the failure stays
/// valid, and resuming again finishes the rest.
pub fn resume(
    effects: &Arc<dyn Effects>,
    redactor: &Arc<Redactor>,
    layout: &Layout,
    inspector: &dyn Inspector,
    grants: &dyn Grants,
) -> Result<ResumedSession, ResumeError> {
    resume_with_stores(
        effects,
        redactor,
        layout,
        inspector,
        &grant_stores::OneStore(grants),
    )
}

/// Resumes records while selecting a scoped grant store independently for each affected session.
///
/// # Errors
///
/// Returns [`ResumeError`] for record failures. Store selection failures leave answers pending
/// while record-only recovery continues.
pub fn resume_with_stores(
    effects: &Arc<dyn Effects>,
    redactor: &Arc<Redactor>,
    layout: &Layout,
    inspector: &dyn Inspector,
    grants: &dyn GrantStores,
) -> Result<ResumedSession, ResumeError> {
    let Opened {
        records,
        repaired,
        writer,
    } = open(Arc::clone(effects), Arc::clone(redactor), layout.clone())?;
    let payloads = Payloads::new(effects.as_ref(), layout);
    let found = Replay::fold(&records, &payloads)?;
    let proven_reads = read_proof::root(&records, &payloads, &found.operations);
    let from_seq = records.last().map_or(Seq(0), |record| record.seq);
    let original_len = records.len();
    let mut session = Session { writer, records };
    let mut stored =
        grants::store_unclosed(&session.records, session.id(), &session.records, grants);
    let recovery = Recovery {
        effects,
        redactor,
        inspector,
        grants,
    };
    let children = children::recover(&session, layout, &found.operations, &recovery)?;
    let reconcile = settle::operations(
        &mut session,
        &found.operations,
        inspector,
        &stored.declined_calls,
        children.delegates,
        &proven_reads,
    )?;
    stored.extend(children.grants);
    finish_open_turn(&mut session, &found)?;
    session.append(RecordBody::Resumed(resumed_record(
        from_seq, repaired, &reconcile, found,
    )))?;
    let replay = Replay::fold(&session.records, &payloads)?;
    let automatic_closures =
        closures(&session.records[original_len..]) + children.automatic_closures;
    Ok(ResumedSession {
        session,
        replay,
        reconcile,
        repaired,
        grants: stored.closures,
        pending_grants: stored.pending,
        children: children.open,
        automatic_closures,
    })
}

fn closures(records: &[Record]) -> usize {
    records
        .iter()
        .filter(|record| {
            matches!(
                record.body,
                RecordBody::ToolOutcome(_)
                    | RecordBody::RequestOutcome(_)
                    | RecordBody::CompactionFailed(_)
            )
        })
        .count()
}

/// The record that closes a resume, its lists cut to their bound.
fn resumed_record(
    from_seq: Seq,
    repaired: bool,
    reconcile: &[ReconcileEntry],
    mut found: Replay,
) -> Resumed {
    let kept = fitting(reconcile);
    let reconcile_omitted = (reconcile.len() - kept) as u64;
    let queued_omitted = bound(&mut found.queued_inputs);
    let missing_omitted = bound(&mut found.payloads_missing);
    let omitted = Omitted {
        reconcile: reconcile_omitted,
        queued_inputs: queued_omitted,
        payloads_missing: missing_omitted,
    };
    Resumed {
        from_seq,
        repaired,
        reconcile: reconcile[..kept].to_vec(),
        queued_inputs: found.queued_inputs,
        payloads_missing: found.payloads_missing,
        omitted: (omitted != Omitted::default()).then_some(omitted),
    }
}

/// Cuts `items` to what fits and returns how many were left out.
fn bound<T: Serialize>(items: &mut Vec<T>) -> u64 {
    let fits = fitting(items);
    let omitted = (items.len() - fits) as u64;
    items.truncate(fits);
    omitted
}

/// Ends the turn a crash cut, with the totals of every attempt it made. An
/// attempt still open when found is counted as resume settles it, with its
/// whole reservation uncertain.
fn finish_open_turn(session: &mut Session, found: &Replay) -> Result<(), ResumeError> {
    let Some(turn) = found.open_turn else {
        return Ok(());
    };
    let started = session
        .records
        .iter()
        .rev()
        .find_map(|record| match record.body {
            RecordBody::TurnStarted(_) => Some(record.seq),
            _ => None,
        });
    let mut steps = 0;
    let mut usage = Usage::default();
    let mut cost = Cost::default();
    let attempts = found
        .operations
        .requests
        .range(started.map_or(Seq(0), |seq| Seq(seq.0 + 1))..)
        .flat_map(|(_, attempts)| attempts.values());
    for attempt in attempts {
        if attempt.reserved.attempt == 1 && attempt.reserved.purpose == Purpose::Turn {
            steps += 1;
        }
        let (spent_usage, spent_cost) = attempt.outcome.as_ref().map_or_else(
            || {
                (
                    Usage::default(),
                    settle::interrupted_cost(&attempt.reserved),
                )
            },
            |outcome| (outcome.usage, outcome.cost_usd),
        );
        usage = usage.saturating_add(spent_usage);
        cost = cost.checked_add(spent_cost).ok_or(LedgerOverflow)?;
    }
    session.append(RecordBody::TurnFinished(TurnFinished {
        turn,
        reason: TurnEnd::Interrupted,
        steps,
        usage,
        cost_usd: cost,
    }))?;
    Ok(())
}

#[cfg(test)]
mod tests;
