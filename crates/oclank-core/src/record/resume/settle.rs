//! The transition table: what resume writes for each operation a crash left
//! open, and which ones it leaves to the user.

use std::collections::{BTreeMap, BTreeSet};

use super::children::Child;
use super::grants::declined_text;
use super::{Inspector, Session, edit};
use crate::record::{
    Accounting, Answer, ApprovalAnswered, Attempt, CompactionFailed, CompactionFailure, Cost,
    DenyReason, Envelope, EnvelopeStatus, GrantDecline, Money, Op, Operations, Origin, Ownership,
    ProcessOutcome, ReconcileEntry, ReconcileKind, Reconciled, RecordBody, RequestOutcome,
    RequestReserved, RequestStatus, Seq, SessionId, Spill, StopObserved, ToolCall, ToolOperation,
    ToolOutcome, ToolState, ToolStatus, UncalledToolUse, Usage, Verdict, WriteError,
};

/// What a model is told about an operation a crash cut.
const INTERRUPTED: &str = "Interrupted by a crash and not run again.";

/// What a model is told about a denial whose reason was not recorded.
const DENIED_UNRECORDED: &str = "Denied by the policy; the reason was not recorded.";

/// What a model is told about a delegate whose child a crash cut, before
/// what the child had found.
const DELEGATE_INTERRUPTED: &str =
    "The delegated session was interrupted by a crash and not run again.";

/// Added when the operation ran a command, which a crash does not stop.
const MAY_STILL_RUN: &str = " The command may still be running.";

/// An operation without its terminal record.
#[derive(Clone, Copy)]
enum Open<'a> {
    Tool(&'a ToolOperation),
    Uncalled(&'a UncalledToolUse),
    Request(&'a Attempt),
    Undo(Op),
    Compaction(Op),
}

/// Every operation without its terminal record, in the order resume
/// settles them: by op, and then the tool uses that have no call yet, whose
/// ops are the calls resume is about to write. A crash between a call and
/// its outcome therefore leaves the conversation in the same order.
fn open_operations(operations: &Operations) -> Vec<Open<'_>> {
    let mut open: Vec<((Seq, u32), Open<'_>)> = Vec::new();
    for (op, tool) in &operations.tools {
        open.push(((*op, 0), Open::Tool(tool)));
    }
    for (op, attempts) in &operations.requests {
        for (number, attempt) in attempts {
            if attempt.outcome.is_none() {
                open.push(((*op, *number), Open::Request(attempt)));
            }
        }
    }
    for (op, undo) in &operations.undos {
        if undo.outcome.is_none() {
            open.push(((*op, 0), Open::Undo(*op)));
        }
    }
    for (op, compaction) in &operations.compactions {
        if !compaction.ended {
            open.push(((*op, 0), Open::Compaction(*op)));
        }
    }
    open.sort_by_key(|(key, _)| *key);
    let uncalled = operations.uncalled.iter().map(Open::Uncalled);
    open.into_iter()
        .map(|(_, operation)| operation)
        .chain(uncalled)
        .collect()
}

/// Writes every automatic transition and returns what is left to the user.
///
/// `children` holds what recovery found for each open delegate, which settles
/// the delegate instead of the table's uncertain row.
pub(super) fn operations(
    session: &mut Session,
    operations: &Operations,
    inspector: &dyn Inspector,
    declined: &BTreeMap<Op, GrantDecline>,
    mut children: BTreeMap<Op, Child>,
    proven_reads: &BTreeSet<Op>,
) -> Result<Vec<ReconcileEntry>, WriteError> {
    let mut reconcile = Vec::new();
    for operation in open_operations(operations) {
        if let Open::Tool(tool) = operation
            && tool.state() == ToolState::Uncertain
            && proven_reads.contains(&tool.call.op)
        {
            session.append(RecordBody::ToolOutcome(interrupted_read(tool.call.op)))?;
            continue;
        }
        if let Open::Tool(tool) = operation
            && let Some(child) = children.remove(&tool.call.op)
        {
            reconcile.extend(settle_delegate(session, tool.call.op, child)?);
            continue;
        }
        if let Some((op, kind)) = settle(session, operation, inspector, declined)? {
            reconcile.push(ReconcileEntry {
                session: session.id(),
                op: Some(op),
                kind,
            });
        }
    }
    Ok(reconcile)
}

/// Settles a delegate once its child is settled, or names what the user has
/// to settle first.
fn settle_delegate(
    session: &mut Session,
    op: Op,
    child: Child,
) -> Result<Vec<ReconcileEntry>, WriteError> {
    match child {
        Child::Unreadable(id) => Ok(vec![ReconcileEntry {
            session: id,
            op: None,
            kind: ReconcileKind::Unreadable,
        }]),
        Child::Waiting(entries) => Ok(entries),
        Child::Settled(envelope) => {
            session.append(RecordBody::ToolOutcome(delegated(op, envelope)))?;
            Ok(Vec::new())
        }
    }
}

/// The outcome of a delegate whose child a crash cut and resume settled: the
/// child's findings so far as the result, and its totals in the envelope.
pub(super) fn delegated(op: Op, envelope: Envelope) -> ToolOutcome {
    let result = match &envelope.findings {
        Spill::Inline(findings) if !findings.is_empty() => {
            format!("{DELEGATE_INTERRUPTED}\n{findings}")
        }
        _ => DELEGATE_INTERRUPTED.to_owned(),
    };
    ToolOutcome {
        status: ToolStatus::Reconciled,
        reason: None,
        result: Spill::Inline(result),
        envelope: Some(envelope),
        ..not_executed(op, DenyReason::Resumed)
    }
}

/// Settles one operation, or names what the user has to settle about it.
fn settle(
    session: &mut Session,
    operation: Open<'_>,
    inspector: &dyn Inspector,
    declined: &BTreeMap<Op, GrantDecline>,
) -> Result<Option<(Op, ReconcileKind)>, WriteError> {
    let body = match operation {
        Open::Tool(tool) => {
            let kind = settle_tool(session, tool, inspector, declined.get(&tool.call.op))?;
            return Ok(kind.map(|kind| (tool.call.op, kind)));
        }
        Open::Uncalled(tool_use) => return settle_uncalled(session, tool_use).map(|()| None),
        Open::Request(attempt) => {
            RecordBody::RequestOutcome(interrupted_request(&attempt.reserved))
        }
        Open::Undo(op) => return Ok(Some((op, ReconcileKind::Undo))),
        Open::Compaction(op) => RecordBody::CompactionFailed(CompactionFailed {
            op,
            reason: CompactionFailure::Interrupted,
            tokens_before: 0,
            tokens_after: 0,
        }),
    };
    session.append(body)?;
    Ok(None)
}

/// Settles one tool operation by its row of the table, or names what the
/// user has to settle.
fn settle_tool(
    session: &mut Session,
    tool: &ToolOperation,
    inspector: &dyn Inspector,
    declined: Option<&GrantDecline>,
) -> Result<Option<ReconcileKind>, WriteError> {
    let op = tool.call.op;
    let outcome = match tool.state() {
        ToolState::Settled => return Ok(None),
        ToolState::NotEvaluated | ToolState::NotPrompted => not_executed(op, DenyReason::Resumed),
        ToolState::NotStarted => match declined {
            Some(reason) => ToolOutcome {
                result: Spill::Inline(declined_text(*reason).to_owned()),
                ..not_executed(op, DenyReason::Resumed)
            },
            None => not_executed(op, DenyReason::Resumed),
        },
        ToolState::Denied => match tool.decision.as_ref().and_then(|d| d.deny_reason.flatten()) {
            Some(reason) => denied(op, Some(reason.into())),
            // A decision recorded without its reason is not given a guessed one.
            None => ToolOutcome {
                result: Spill::Inline(DENIED_UNRECORDED.to_owned()),
                ..denied(op, None)
            },
        },
        ToolState::AwaitingApproval => {
            if let Some(intent_hash) = &tool.prompted {
                session.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
                    op,
                    intent_hash: intent_hash.clone(),
                    answer: Answer::Expired,
                    rule: None,
                }))?;
            }
            not_executed(op, DenyReason::Expired)
        }
        ToolState::Refused => denied(op, Some(DenyReason::User)),
        ToolState::Expired => not_executed(op, DenyReason::Expired),
        ToolState::Uncertain if tool.is_confined() => {
            interrupted(tool, session.writer.worktree(), inspector)
        }
        ToolState::Uncertain => return Ok(Some(ReconcileKind::UncertainEffect)),
        ToolState::ReconciledWithoutOutcome => match &tool.reconciled {
            Some(reconciled) => settled(reconciled),
            None => return Ok(None),
        },
        // On a confined operation unknown ownership is shown and blocks
        // nothing: whatever survived stays inside roots the next command sees.
        ToolState::OwnershipUnknown if tool.is_confined() => return Ok(None),
        ToolState::OwnershipUnknown => return Ok(Some(ReconcileKind::Ownership)),
    };
    session.append(RecordBody::ToolOutcome(outcome))?;
    Ok(None)
}

/// Gives a tool use no `tool_call` took up its call, then settles that call
/// as never evaluated, so every tool use ends with an outcome.
fn settle_uncalled(session: &mut Session, tool_use: &UncalledToolUse) -> Result<(), WriteError> {
    let op = session.writer.next_seq();
    session.append(RecordBody::ToolCall(uncalled_call(op, tool_use)))?;
    let outcome = not_executed(op, DenyReason::Resumed);
    session.append(RecordBody::ToolOutcome(outcome))?;
    Ok(())
}

/// The call resume writes for a tool use. It shows no arguments: nothing in
/// a `tool_call` spills, and the arguments, which the model output keeps,
/// could outgrow the line once escaped again or redacted with a credential
/// that became known since. The id and the name fit, because the model
/// output carried them with more around them.
fn uncalled_call(op: Op, tool_use: &UncalledToolUse) -> ToolCall {
    ToolCall {
        op,
        call_id: tool_use.id.clone(),
        tool: tool_use.name.clone(),
        args_display: String::new(),
        origin: Origin::Model {
            output: tool_use.output,
            index: tool_use.index,
        },
    }
}

const fn not_executed(op: Op, reason: DenyReason) -> ToolOutcome {
    ToolOutcome {
        op,
        status: ToolStatus::NotExecuted,
        reason: Some(reason),
        error: None,
        exit: None,
        duration_ms: 0,
        result: Spill::Inline(String::new()),
        capture: None,
        touched: None,
        process: None,
        edit: None,
        envelope: None,
    }
}

fn interrupted_read(op: Op) -> ToolOutcome {
    ToolOutcome {
        status: ToolStatus::Interrupted,
        reason: Some(DenyReason::Resumed),
        result: Spill::Inline(
            "Read interrupted; no result was recorded and nothing was rerun.".to_owned(),
        ),
        ..not_executed(op, DenyReason::Resumed)
    }
}

fn denied(op: Op, reason: Option<DenyReason>) -> ToolOutcome {
    ToolOutcome {
        status: ToolStatus::Denied,
        reason,
        ..not_executed(op, DenyReason::Resumed)
    }
}

/// What a model is told about a delegate whose child could not be read and
/// the user acknowledged, before any note.
const UNREADABLE_ACKNOWLEDGED: &str =
    "The child's records could not be read; the user acknowledged it";

/// The outcome that settles a delegate whose child could not be read: an
/// `unreadable` envelope with no usage and the whole cap uncertain, so later
/// replay keeps the cap on the books from the envelope alone.
pub(super) fn unreadable(op: Op, child: SessionId, cap: Money, note: &str) -> ToolOutcome {
    let result = if note.is_empty() {
        format!("{UNREADABLE_ACKNOWLEDGED}.")
    } else {
        format!("{UNREADABLE_ACKNOWLEDGED}: {note}")
    };
    ToolOutcome {
        status: ToolStatus::Reconciled,
        reason: None,
        result: Spill::Inline(result),
        envelope: Some(Envelope {
            status: EnvelopeStatus::Unreadable,
            findings: Spill::Inline(String::new()),
            paths: Vec::new(),
            paths_omitted: 0,
            transcript: child,
            usage: Usage::default(),
            cost_usd: Cost {
                charged: Money::ZERO,
                uncertain: cap,
            },
        }),
        ..not_executed(op, DenyReason::Resumed)
    }
}

/// The outcome of an operation the user gave a verdict on.
pub(super) fn settled(reconciled: &Reconciled) -> ToolOutcome {
    ToolOutcome {
        status: ToolStatus::Reconciled,
        reason: None,
        result: Spill::Inline(settled_text(reconciled)),
        ..not_executed(reconciled.op, DenyReason::Resumed)
    }
}

/// What a model is told about an operation the user settled: the verdict,
/// the note in place of the full stop when there is one, and what a stop of
/// its supervisor showed.
fn settled_text(reconciled: &Reconciled) -> String {
    let verdict = match reconciled.verdict {
        Some(Verdict::Done) => "done",
        Some(Verdict::Failed) => "failed",
        None => return String::new(),
    };
    let mut text = format!("The user settled this as {verdict}");
    if reconciled.note.is_empty() {
        text.push('.');
    } else {
        text.push_str(": ");
        text.push_str(&reconciled.note);
    }
    text.push_str(match reconciled.stop {
        None => "",
        Some(StopObserved::Exited) => " The supervisor was asked to stop at resume and exited.",
        Some(StopObserved::Running) => {
            " The supervisor was asked to stop at resume, and its exit was not confirmed, so it may still be running."
        }
        Some(StopObserved::NotSignalled) => {
            " No stop signal was sent, so whether the supervisor exited was not confirmed."
        }
    });
    text
}

/// The outcome of a confined operation a crash cut: for an edit or a write,
/// what its path holds, and for a command, that it may still be running.
fn interrupted(tool: &ToolOperation, worktree: &str, inspector: &dyn Inspector) -> ToolOutcome {
    let runs_command = tool.runs_command();
    let mut result = INTERRUPTED.to_owned();
    if runs_command {
        result.push_str(MAY_STILL_RUN);
    }
    let mut touched = None;
    if let Some(intent) = tool.file_change() {
        let settlement = edit::settle(intent, worktree, inspector);
        result.push('\n');
        result.push_str(&settlement.found);
        touched = settlement.touched.map(|touched| vec![touched]);
    }
    ToolOutcome {
        status: ToolStatus::Interrupted,
        result: Spill::Inline(result),
        touched,
        process: runs_command.then(|| ProcessOutcome {
            pgid: tool.process.as_ref().map(|process| process.pgid),
            reaped: false,
            ownership: Ownership::Unknown,
        }),
        ..not_executed(tool.call.op, DenyReason::Resumed)
    }
}

/// What an attempt a crash cut costs: its whole reservation, uncertain,
/// because nothing proves it never left the host.
pub(super) const fn interrupted_cost(reserved: &RequestReserved) -> Cost {
    Cost {
        charged: Money::ZERO,
        uncertain: reserved.reservation_usd,
    }
}

fn interrupted_request(reserved: &RequestReserved) -> RequestOutcome {
    RequestOutcome {
        op: reserved.op,
        attempt: reserved.attempt,
        status: RequestStatus::Interrupted,
        error: None,
        usage: Usage::default(),
        accounting: Accounting::Interrupted,
        cost_usd: interrupted_cost(reserved),
        stop_reason: None,
    }
}
