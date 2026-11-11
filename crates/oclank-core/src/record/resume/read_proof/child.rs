//! A child's original root-policy ceiling cannot be extended by later recovery writes.

use std::collections::BTreeSet;

use super::{first_header, latest_policy, one, reads, worktree_agrees};
use crate::record::replay::Payloads;
use crate::record::{
    ConfigSource, Header, Op, Operations, ParentRef, Policy, Record, RecordBody, Seq,
};

fn original_ceiling(root: &[Record], header: &Header, parent: ParentRef) -> Option<Seq> {
    let root_header = first_header(root)?;
    if root_header.parent.is_some()
        || root_header.session != parent.session
        || header.parent != Some(parent)
    {
        return None;
    }
    let (opened, call) = one(root.iter().filter_map(|record| match &record.body {
        RecordBody::ToolCall(call) if call.op == parent.op => Some((record.seq, call)),
        _ => None,
    }))?;
    let (intent_seq, intent) = one(root.iter().filter_map(|record| match &record.body {
        RecordBody::ToolIntent(intent) if intent.op == parent.op => Some((record.seq, intent)),
        _ => None,
    }))?;
    if opened != parent.op
        || call.tool != "delegate"
        || intent.tool != "delegate"
        || intent.child.flatten() != Some(header.session)
        || opened >= intent_seq
    {
        return None;
    }
    let loaded = root.last()?.seq;
    let first_resume = root.iter().find_map(|record| match &record.body {
        RecordBody::Resumed(resumed) if record.seq > parent.op => Some((record.seq, resumed)),
        _ => None,
    });
    let ceiling = match first_resume {
        Some((seq, resumed)) => {
            if !(intent_seq <= resumed.from_seq && resumed.from_seq < seq && seq <= loaded) {
                return None;
            }
            resumed.from_seq
        }
        None => loaded,
    };
    Some(ceiling)
}

fn same_policy(copy: &Policy, root: &Policy) -> bool {
    let Policy {
        mode,
        lowered_from,
        rules,
        deny_rules,
        protected_paths,
        secret_exclusions,
        sandbox,
        no_sandbox_flag,
        source: _,
        from_answer,
        declined,
    } = copy;
    *mode == root.mode
        && *lowered_from == root.lowered_from
        && *rules == root.rules
        && *deny_rules == root.deny_rules
        && *protected_paths == root.protected_paths
        && *secret_exclusions == root.secret_exclusions
        && *sandbox == root.sandbox
        && *no_sandbox_flag == root.no_sandbox_flag
        && *from_answer == root.from_answer
        && *declined == root.declined
}

pub(in crate::record::resume) fn child(
    records: &[Record],
    payloads: &Payloads<'_>,
    operations: &Operations,
    root: &[Record],
    parent: ParentRef,
) -> BTreeSet<Op> {
    let Some(header) = first_header(records) else {
        return BTreeSet::new();
    };
    let Some(ceiling) = original_ceiling(root, header, parent) else {
        return BTreeSet::new();
    };
    if !worktree_agrees(records, &header.worktree) {
        return BTreeSet::new();
    }
    reads(records, payloads, operations, header, |decision, seq| {
        if decision.live_policy.session != parent.session {
            return None;
        }
        let referenced = root.iter().find_map(|record| match &record.body {
            RecordBody::Policy(policy)
                if record.seq == decision.live_policy.seq && record.seq <= ceiling =>
            {
                Some(policy)
            }
            _ => None,
        })?;
        let (_, copied) = latest_policy(records, seq)?;
        (matches!(
            copied.source,
            ConfigSource::Parent | ConfigSource::ParentUpdate
        ) && same_policy(copied, referenced))
        .then_some(())
    })
}
