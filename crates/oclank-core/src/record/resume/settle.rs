//! The transition table: what resume writes for each operation a crash left
//! open, and which ones it leaves to the user.

use super::{Inspector, Session};
use crate::record::{
    Accounting, Answer, ApprovalAnswered, Attempt, CompactionFailed, CompactionFailure, Cost,
    DenyReason, MAX_LINE_BYTES, Money, Op, Operations, Origin, Ownership, ProcessOutcome,
    ReconcileEntry, ReconcileKind, RecordBody, RequestOutcome, RequestReserved, RequestStatus, Seq,
    Spill, ToolCall, ToolOperation, ToolOutcome, ToolState, ToolStatus, UncalledToolUse, Usage,
    Verdict, WriteError,
};

/// What a model is told about an operation a crash cut.
const INTERRUPTED: &str = "Interrupted by a crash and not run again.";

/// The most a written call's display may take, in bytes of escaped JSON.
const DISPLAY_LIMIT: usize = 1024;

/// What a call's line holds beyond its fields: `seq`, `at`, `type`, the
/// redacted flag and the newline.
const LINE_SLACK: usize = 256;

/// Ends a display that was cut.
const CUT_MARKER: &str = " [cut]";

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
pub(super) fn operations(
    session: &mut Session,
    operations: &Operations,
    inspector: &dyn Inspector,
) -> Result<Vec<ReconcileEntry>, WriteError> {
    let mut reconcile = Vec::new();
    for operation in open_operations(operations) {
        if let Some((op, kind)) = settle(session, operation, inspector)? {
            reconcile.push(ReconcileEntry {
                session: session.id,
                op: Some(op),
                kind,
            });
        }
    }
    Ok(reconcile)
}

/// Settles one operation, or names what the user has to settle about it.
fn settle(
    session: &mut Session,
    operation: Open<'_>,
    inspector: &dyn Inspector,
) -> Result<Option<(Op, ReconcileKind)>, WriteError> {
    let body = match operation {
        Open::Tool(tool) => {
            let kind = settle_tool(session, tool, inspector)?;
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
) -> Result<Option<ReconcileKind>, WriteError> {
    let op = tool.call.op;
    let outcome = match tool.state() {
        ToolState::Settled => return Ok(None),
        ToolState::NotEvaluated | ToolState::NotPrompted | ToolState::NotStarted => {
            not_executed(op, DenyReason::Resumed)
        }
        ToolState::Denied => {
            let reason = tool.decision.as_ref().and_then(|d| d.deny_reason);
            denied(op, reason.map(DenyReason::from))
        }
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
        ToolState::Uncertain if tool.is_confined() => interrupted(tool, inspector),
        ToolState::Uncertain => return Ok(Some(ReconcileKind::UncertainEffect)),
        ToolState::ReconciledWithoutOutcome => {
            let result = tool.reconciled.as_ref().map(|reconciled| {
                let verdict = match reconciled.verdict {
                    Verdict::Done => "done",
                    Verdict::Failed => "failed",
                };
                format!("The user settled this as {verdict}: {}", reconciled.note)
            });
            ToolOutcome {
                status: ToolStatus::Reconciled,
                reason: None,
                result: Spill::Inline(result.unwrap_or_default()),
                ..not_executed(op, DenyReason::Resumed)
            }
        }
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

/// The call resume writes for a tool use. Nothing in a `tool_call` spills,
/// so the display gets only the room its line has left: a model output near
/// the bound would otherwise yield a call that can never be written.
fn uncalled_call(op: Op, tool_use: &UncalledToolUse) -> ToolCall {
    let mut call = ToolCall {
        op,
        call_id: tool_use.id.clone(),
        tool: tool_use.name.clone(),
        args_display: String::new(),
        origin: Origin::Model {
            output: tool_use.output,
            index: tool_use.index,
        },
    };
    // A call that cannot be measured gets no display at all.
    let used = serde_json::to_vec(&call).map_or(MAX_LINE_BYTES, |json| json.len());
    // Redaction may lengthen presentation text, so the display takes half.
    let room = MAX_LINE_BYTES.saturating_sub(used + LINE_SLACK) / 2;
    call.args_display = clipped(&tool_use.display, room.min(DISPLAY_LIMIT));
    call
}

/// `text` cut to at most `room` bytes of escaped JSON, marked when cut.
fn clipped(text: &str, room: usize) -> String {
    if text.chars().map(escaped_len).sum::<usize>() <= room {
        return text.to_owned();
    }
    let Some(mut left) = room.checked_sub(CUT_MARKER.len()) else {
        return String::new();
    };
    let mut kept: String = text
        .chars()
        .take_while(|c| {
            let fits = escaped_len(*c) <= left;
            left = left.saturating_sub(escaped_len(*c));
            fits
        })
        .collect();
    kept.push_str(CUT_MARKER);
    kept
}

/// The bytes a character takes inside a JSON string.
const fn escaped_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        '\0'..='\u{1f}' => 6,
        _ => c.len_utf8(),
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

fn denied(op: Op, reason: Option<DenyReason>) -> ToolOutcome {
    ToolOutcome {
        status: ToolStatus::Denied,
        reason,
        ..not_executed(op, DenyReason::Resumed)
    }
}

/// The outcome of a confined operation a crash cut: what the inspector
/// found, and, for a command, that it may still be running.
fn interrupted(tool: &ToolOperation, inspector: &dyn Inspector) -> ToolOutcome {
    let runs_command = tool.runs_command();
    let mut result = INTERRUPTED.to_owned();
    if runs_command {
        result.push_str(MAY_STILL_RUN);
    }
    if let Some(intent) = &tool.intent {
        let found = inspector.inspect(intent);
        if !found.is_empty() {
            result.push('\n');
            result.push_str(&found);
        }
    }
    ToolOutcome {
        status: ToolStatus::Interrupted,
        result: Spill::Inline(result),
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
