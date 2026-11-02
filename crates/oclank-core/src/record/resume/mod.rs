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
mod grants;
mod probe;
mod reconcile;
mod settle;

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;

use super::{
    Cost, Effects, Layout, LedgerOverflow, MAX_LINE_BYTES, Omitted, OpenError, Opened, Purpose,
    ReconcileEntry, Record, RecordBody, Replay, Resumed, Seq, SessionId, ToolIntent, TurnEnd,
    TurnFinished, Usage, WriteError, Writer, open,
};
use children::{OpenChild, Recovery};

use crate::record::replay::Payloads;
use crate::redact::Redactor;
pub use grants::{GrantClosure, Grants, PendingGrant, Stored};
pub use probe::{BoundSupervisor, Probe, ProcessHandle, Processes, STOP_WAIT, Unbound, probe};
pub use reconcile::{Action, MAX_NOTE_BYTES, ReconcileError};

/// The most JSON each list in `resumed` may hold: three of them stay inside
/// the line bound with room for the rest of the record.
const LIST_BUDGET: usize = MAX_LINE_BYTES / 4;

/// Looks at what a confined operation left behind when a crash cut it.
///
/// An edit or a write compares the file with its intended result; nothing
/// is changed.
pub trait Inspector {
    /// What was found, in words the model reads; empty when there is nothing
    /// to check.
    fn inspect(&self, intent: &ToolIntent) -> String;
}

/// A session resumed and ready for the user.
pub struct ResumedSession {
    /// The root session, its writer positioned after the `resumed` record.
    /// Every append goes through [`ResumedSession::append`], so `replay`
    /// folds every record written.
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
    effects: Arc<dyn Effects>,
    layout: Layout,
}

impl ResumedSession {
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

    /// Makes every record written so far durable.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Damaged`] when the sync fails.
    pub fn sync_pending(&mut self) -> Result<(), WriteError> {
        self.session.writer.sync_pending()
    }

    /// Hands the writer to the engine, which continues the session. The
    /// children of open delegates are released.
    #[must_use]
    pub fn into_writer(self) -> Writer {
        self.session.writer
    }

    fn refold(&mut self) -> Result<(), LedgerOverflow> {
        let payloads = Payloads::new(self.effects.as_ref(), &self.layout);
        self.replay = Replay::fold(&self.session.records, &payloads)?;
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
    id: SessionId,
}

impl Session {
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
    let Opened {
        records,
        repaired,
        writer,
    } = open(Arc::clone(effects), Arc::clone(redactor), layout.clone())?;
    let payloads = Payloads::new(effects.as_ref(), layout);
    let found = Replay::fold(&records, &payloads)?;
    let from_seq = records.last().map_or(Seq(0), |record| record.seq);
    let id = records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Header(header) => Some(header.session),
            _ => None,
        })
        .ok_or(OpenError::NoSession)?;
    let mut session = Session {
        writer,
        records,
        id,
    };
    let mut stored = grants::store_unclosed(&session.records, id, &session.records, grants);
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
    )?;
    stored.extend(children.grants);
    finish_open_turn(&mut session, &found)?;
    session.append(RecordBody::Resumed(resumed_record(
        from_seq, repaired, &reconcile, found,
    )))?;
    let replay = Replay::fold(&session.records, &payloads)?;
    Ok(ResumedSession {
        session,
        replay,
        reconcile,
        repaired,
        grants: stored.closures,
        pending_grants: stored.pending,
        children: children.open,
        effects: Arc::clone(effects),
        layout: layout.clone(),
    })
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

/// How many leading items fit [`LIST_BUDGET`] as JSON.
fn fitting<T: Serialize>(items: &[T]) -> usize {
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
        let spent = attempt.outcome.as_ref().map_or_else(
            || {
                (
                    Usage::default(),
                    settle::interrupted_cost(&attempt.reserved),
                )
            },
            |outcome| (outcome.usage, outcome.cost_usd),
        );
        usage = add_usage(usage, spent.0);
        cost = add_cost(cost, spent.1).ok_or(LedgerOverflow)?;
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

/// The sum of two usages, each count saturating.
const fn add_usage(total: Usage, more: Usage) -> Usage {
    Usage {
        input: total.input.saturating_add(more.input),
        output: total.output.saturating_add(more.output),
        cache_read: total.cache_read.saturating_add(more.cache_read),
        cache_write: total.cache_write.saturating_add(more.cache_write),
        reported: total.reported || more.reported,
    }
}

fn add_cost(total: Cost, more: Cost) -> Option<Cost> {
    Some(Cost {
        charged: total.charged.checked_add(more.charged)?,
        uncertain: total.uncertain.checked_add(more.uncertain)?,
    })
}

#[cfg(test)]
mod tests;
