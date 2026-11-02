//! Resuming a session: settling what a crash left open, without redoing it.
//!
//! Resume executes nothing, sends nothing and spends nothing. It takes its
//! authority from the current invocation, never from a record, writes each
//! automatic transition of the record contract exactly once, and returns
//! what only the user can settle. Because every settlement is decided from
//! the records alone, running resume again after a crash at any point
//! settles nothing twice.

mod settle;

use std::sync::Arc;

use serde::Serialize;

use super::{
    ConfigSource, Cost, Effects, Layout, LedgerOverflow, MAX_LINE_BYTES, Omitted, OpenError,
    Opened, PermissionMode, Policy, Purpose, ReconcileEntry, Record, RecordBody, Replay, Resumed,
    SandboxState, Seq, SessionId, ToolIntent, TurnEnd, TurnFinished, Usage, WriteError, Writer,
    open,
};
use crate::record::replay::Payloads;
use crate::redact::Redactor;

/// The most JSON each list in `resumed` may hold: three of them stay inside
/// the line bound with room for the rest of the record.
const LIST_BUDGET: usize = MAX_LINE_BYTES / 4;

/// What the current invocation says about confinement, which is the only
/// source of a sandbox exemption.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invocation {
    /// What the sandbox probe found just now.
    pub sandbox: SandboxState,
    /// Whether this invocation carries `--no-sandbox`.
    pub no_sandbox: bool,
}

/// Looks at what a confined operation left behind when a crash cut it.
///
/// The edit tools compare the file with the intended result and the git tool
/// checks for the commit or ref; neither changes anything.
pub trait Inspector {
    /// What was found, in words the model reads; empty when there is nothing
    /// to check.
    fn inspect(&self, intent: &ToolIntent) -> String;
}

/// A session resumed and ready for the user.
pub struct ResumedSession {
    /// Positioned after the `resumed` record.
    pub writer: Writer,
    /// The state after settlement, which is what a model is sent.
    pub replay: Replay,
    /// What the user must settle before anything continues.
    pub reconcile: Vec<ReconcileEntry>,
    /// Whether a torn tail was removed on open.
    pub repaired: bool,
    /// Whether full-auto was lowered to ask because the sandbox is
    /// unavailable, which the user has to be told.
    pub lowered_to_ask: bool,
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
        let appended = self.writer.append(body)?;
        self.records.push(appended.record);
        Ok(appended.seq)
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
    redactor: Arc<Redactor>,
    layout: &Layout,
    invocation: &Invocation,
    inspector: &dyn Inspector,
) -> Result<ResumedSession, ResumeError> {
    let Opened {
        records,
        repaired,
        writer,
    } = open(Arc::clone(effects), redactor, layout.clone())?;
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
    let lowered_to_ask = reestablish_authority(&mut session, &found, invocation)?;
    let reconcile = settle::operations(&mut session, &found.operations, inspector)?;
    finish_open_turn(&mut session, &found)?;
    session.append(RecordBody::Resumed(resumed_record(
        from_seq, repaired, &reconcile, found,
    )))?;
    let replay = Replay::fold(&session.records, &payloads)?;
    Ok(ResumedSession {
        writer: session.writer,
        replay,
        reconcile,
        repaired,
        lowered_to_ask,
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
    let mut used = 0_usize;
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

/// Writes the policy this invocation runs under: the latest snapshot with a
/// fresh probe and the current flag, so that no record restores an
/// exemption. Returns whether full-auto had to be lowered.
fn reestablish_authority(
    session: &mut Session,
    found: &Replay,
    invocation: &Invocation,
) -> Result<bool, WriteError> {
    // Without a policy no turn ever started, so nothing ran under one.
    let Some((_, latest)) = &found.policy else {
        return Ok(false);
    };
    let lowered = latest.mode == PermissionMode::FullAuto
        && !invocation.sandbox.available
        && !invocation.no_sandbox;
    session.append(RecordBody::Policy(Policy {
        mode: if lowered {
            PermissionMode::Ask
        } else {
            latest.mode
        },
        sandbox: invocation.sandbox.clone(),
        no_sandbox_flag: invocation.no_sandbox,
        source: ConfigSource::Resume,
        from_answer: None,
        ..latest.clone()
    }))?;
    Ok(lowered)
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
