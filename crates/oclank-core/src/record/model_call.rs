//! The completed producing request and sequential block admission stay in one turn.

use crate::provider::Disposition;
use crate::record::{
    DenyReason, JsonObject, ModelOutput, Origin, Purpose, Record, RecordBody, RequestStatus, Seq,
    Spill, StoredBlock, ToolCall, ToolOutcome, ToolStatus, TurnStarted,
};

pub(super) struct Original<'a> {
    pub(super) turn_seq: Seq,
    pub(super) turn: &'a TurnStarted,
    pub(super) output: Seq,
    pub(super) index: u32,
    pub(super) args: &'a Spill<JsonObject>,
}

fn claimed_call(records: &[Record], output: Seq, index: u32) -> Option<(Seq, &ToolCall)> {
    one(records.iter().filter_map(|record| match &record.body {
        RecordBody::ToolCall(call) if call.origin == (Origin::Model { output, index }) => {
            Some((record.seq, call))
        }
        _ => None,
    }))
}

const fn continues(outcome: &ToolOutcome) -> bool {
    match outcome.status {
        ToolStatus::Ok | ToolStatus::Error | ToolStatus::Denied => true,
        ToolStatus::NotExecuted => matches!(
            outcome.reason,
            Some(DenyReason::Disposition | DenyReason::NotOffered)
        ),
        ToolStatus::Cancelled
        | ToolStatus::Timeout
        | ToolStatus::Interrupted
        | ToolStatus::Reconciled => false,
    }
}

fn sequential(
    records: &[Record],
    content: &[StoredBlock],
    output: Seq,
    index: u32,
    request_outcome: Seq,
    call_seq: Seq,
    intent_seq: Seq,
) -> Option<()> {
    let mut previous = request_outcome;
    for (position, block) in content.iter().enumerate().take(index as usize) {
        let StoredBlock::ToolUse { id, name, .. } = block else {
            continue;
        };
        let (opened, call) = claimed_call(records, output, u32::try_from(position).ok()?)?;
        let (ended, outcome) = one(records.iter().filter_map(|record| match &record.body {
            RecordBody::ToolOutcome(outcome) if outcome.op == call.op => {
                Some((record.seq, outcome))
            }
            _ => None,
        }))?;
        if call.op != opened
            || call.call_id != *id
            || call.tool != *name
            || !(previous < opened && opened < ended && ended < call_seq)
            || !continues(outcome)
        {
            return None;
        }
        previous = ended;
    }
    (!records.iter().any(|record| {
        matches!(&record.body,
        RecordBody::ToolCall(call) if matches!(call.origin,
            Origin::Model { output: claimed, index: later } if claimed == output && later > index)
            && record.seq < intent_seq)
    }))
    .then_some(())
}

fn producing_request(
    records: &[Record],
    output: &ModelOutput,
    turn_seq: Seq,
    output_seq: Seq,
    call_seq: Seq,
) -> Option<Seq> {
    let (reserved_seq, reserved) = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::RequestReserved(reserved)
            if reserved.op == output.op && reserved.attempt == output.attempt =>
        {
            Some((record.seq, reserved))
        }
        _ => None,
    }))?;
    let (opener_seq, opener) = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::RequestReserved(reserved)
            if reserved.op == output.op && reserved.attempt == 1 =>
        {
            Some((record.seq, reserved))
        }
        _ => None,
    }))?;
    let (outcome_seq, outcome) = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::RequestOutcome(outcome)
            if outcome.op == output.op && outcome.attempt == output.attempt =>
        {
            Some((record.seq, outcome))
        }
        _ => None,
    }))?;
    if opener_seq != output.op
        || opener.purpose != Purpose::Turn
        || reserved.purpose != Purpose::Turn
        || !(turn_seq < opener_seq
            && opener_seq <= reserved_seq
            && reserved_seq < output_seq
            && output_seq < outcome_seq
            && outcome_seq < call_seq)
        || outcome.status != RequestStatus::Completed
        || records
            .iter()
            .filter(|record| {
                matches!(&record.body, RecordBody::ModelOutput(other)
            if other.op == output.op && other.attempt == output.attempt)
            })
            .count()
            != 1
    {
        return None;
    }
    Some(outcome_seq)
}

pub(super) fn original<'a>(
    records: &'a [Record],
    call_seq: Seq,
    call: &ToolCall,
    intent_seq: Seq,
) -> Option<Original<'a>> {
    let Origin::Model {
        output: output_seq,
        index,
    } = call.origin
    else {
        return None;
    };
    let (turn_seq, turn) = records.iter().rev().find_map(|record| match &record.body {
        RecordBody::TurnStarted(turn) if record.seq < call_seq => Some((record.seq, turn)),
        _ => None,
    })?;
    let end = records.iter().find_map(|record| {
        (record.seq > turn_seq
            && match &record.body {
                RecordBody::TurnStarted(_) => true,
                RecordBody::TurnFinished(finished) => finished.turn == turn.turn,
                _ => false,
            })
        .then_some(record.seq)
    });
    if end.is_some_and(|end| intent_seq >= end) {
        return None;
    }
    let output = records.iter().find_map(|record| match &record.body {
        RecordBody::ModelOutput(output) if record.seq == output_seq => Some(output),
        _ => None,
    })?;
    if output.attempt == 0 || output.partial {
        return None;
    }
    let outcome_seq = producing_request(records, output, turn_seq, output_seq, call_seq)?;
    if claimed_call(records, output_seq, index)?.0 != call_seq {
        return None;
    }
    let StoredBlock::ToolUse {
        id,
        name,
        disposition: Disposition::Executable,
        args,
        ..
    } = output.content.get(index as usize)?
    else {
        return None;
    };
    if *id != call.call_id
        || *name != call.tool
        || output
            .content
            .iter()
            .filter(|block| {
                matches!(block, StoredBlock::ToolUse {
            id: other, disposition: Disposition::Executable, .. } if other == id)
            })
            .count()
            != 1
    {
        return None;
    }
    sequential(
        records,
        &output.content,
        output_seq,
        index,
        outcome_seq,
        call_seq,
        intent_seq,
    )?;
    Some(Original {
        turn_seq,
        turn,
        output: output_seq,
        index,
        args,
    })
}

fn one<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}
