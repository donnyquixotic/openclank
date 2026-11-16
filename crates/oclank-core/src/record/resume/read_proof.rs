//! Original admission evidence permits only interrupted-read settlement.

mod child;
use crate::record::model_call as request;

pub(super) use child::child;

use std::borrow::Cow;
use std::collections::BTreeSet;

use crate::record::replay::Payloads;
use crate::record::{
    Decision, Header, JsonObject, Op, Operations, PermissionDecided, Policy, Record, RecordBody,
    Seq, Spill, ToolState,
};

fn one<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

fn first_header(records: &[Record]) -> Option<&Header> {
    match records.first()? {
        Record {
            seq: Seq(1),
            body: RecordBody::Header(header),
            ..
        } => Some(header),
        _ => None,
    }
}

fn latest_policy(records: &[Record], before: Seq) -> Option<(Seq, &Policy)> {
    records.iter().rev().find_map(|record| match &record.body {
        RecordBody::Policy(policy) if record.seq < before => Some((record.seq, policy)),
        _ => None,
    })
}

fn worktree_agrees(records: &[Record], worktree: &str) -> bool {
    records.iter().all(|record| match &record.body {
        RecordBody::Header(header) => header.worktree == worktree,
        RecordBody::SegmentClosed(closed) => match &closed.next_header.body {
            RecordBody::Header(header) => header.worktree == worktree,
            _ => false,
        },
        _ => true,
    })
}

fn owned_object<'a>(
    field: &'a Spill<JsonObject>,
    owner: &str,
    payloads: &Payloads<'_>,
) -> Option<Cow<'a, JsonObject>> {
    if let Spill::Spilled(reference) = field
        && reference.payload.as_str() != owner
    {
        return None;
    }
    payloads.object(field)
}

fn proven(
    records: &[Record],
    payloads: &Payloads<'_>,
    header: &Header,
    op: Op,
    live_policy: impl FnOnce(&PermissionDecided, Seq) -> Option<()>,
) -> Option<()> {
    let (intent_seq, intent) = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::ToolIntent(intent) if intent.op == op => Some((record.seq, intent)),
        _ => None,
    }))?;
    if !intent.has_read_shape() || intent.cwd != header.worktree {
        return None;
    }
    let (call_seq, call) = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::ToolCall(call) if call.op == op => Some((record.seq, call)),
        _ => None,
    }))?;
    if call_seq != op || call.tool != intent.tool {
        return None;
    }
    let (decision_seq, decision) = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::PermissionDecided(decision) if decision.op == op => {
            Some((record.seq, decision))
        }
        _ => None,
    }))?;
    if !(call_seq < decision_seq
        && decision_seq < intent_seq
        && decision.decision == Decision::Allow
        && matches!(decision.rule, Some(None))
        && matches!(decision.deny_reason, Some(None)))
        || records.iter().any(|record| match &record.body {
            RecordBody::ApprovalRequested(prompt) => prompt.op == op,
            RecordBody::ApprovalAnswered(answer) => answer.op == op,
            RecordBody::ProcessStarted(process) => process.op == op,
            RecordBody::Policy(_) => decision_seq < record.seq && record.seq < intent_seq,
            _ => false,
        })
    {
        return None;
    }
    let origin = request::original(records, call_seq, call, intent_seq)?;
    let (snapshot_seq, _) = latest_policy(records, origin.turn_seq)?;
    if origin.turn.policy != snapshot_seq
        || decision.policy != snapshot_seq
        || intent.policy != snapshot_seq
        || !origin
            .turn
            .tools
            .as_ref()?
            .as_slice()
            .contains(&intent.tool)
    {
        return None;
    }
    live_policy(decision, decision_seq)?;
    let args = owned_object(&intent.args, &format!("{}-args", intent_seq.0), payloads)?;
    let block_args = owned_object(
        origin.args,
        &format!("{}-block-{}", origin.output.0, origin.index),
        payloads,
    )?;
    if args != block_args {
        return None;
    }

    Some(())
}

pub(super) fn root(
    records: &[Record],
    payloads: &Payloads<'_>,
    operations: &Operations,
) -> BTreeSet<Op> {
    let Some(header) = first_header(records) else {
        return BTreeSet::new();
    };
    if header.parent.is_some() || !worktree_agrees(records, &header.worktree) {
        return BTreeSet::new();
    }
    reads(records, payloads, operations, header, |decision, seq| {
        let (live_seq, _) = latest_policy(records, seq)?;
        (decision.live_policy.session == header.session && decision.live_policy.seq == live_seq)
            .then_some(())
    })
}

fn reads(
    records: &[Record],
    payloads: &Payloads<'_>,
    operations: &Operations,
    header: &Header,
    live_policy: impl Fn(&PermissionDecided, Seq) -> Option<()>,
) -> BTreeSet<Op> {
    operations
        .tools
        .iter()
        .filter_map(|(op, tool)| {
            (tool.is_read_candidate()
                && tool.state() == ToolState::Uncertain
                && proven(records, payloads, header, *op, &live_policy).is_some())
            .then_some(*op)
        })
        .collect()
}
