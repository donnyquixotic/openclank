//! Step 4: recovering the child sessions that open delegates spawned.
//!
//! A child runs only inside its parent's process and is never resumed on its
//! own, so resume recovers it as part of the parent: the child's unclosed
//! `always` answers are stored for the root, a root closure the child lacks
//! is copied into it, and the child's operations and open turn are settled
//! by the same table. What the child leaves to the user joins the parent's
//! list. The delegate's outcome waits until the child has nothing left for
//! the user and every answer in it is closed and copied, because once that
//! outcome exists replay reads its envelope and never the child again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::grants::{self, StoredGrants};
use super::{Grants, Inspector, ResumeError, Session, bound, finish_open_turn, settle};
use crate::provider::{ContentBlock, Message, MessageRole};
use crate::record::replay::Payloads;
use crate::record::{
    ConfigSource, Cost, Effects, Envelope, EnvelopeStatus, Layout, Op, Opened, Operations,
    ParentRef, PathRef, ReconcileEntry, Record, RecordBody, Replay, SessionId, Spill, ToolState,
    Usage, WriteError, open,
};
use crate::redact::Redactor;

/// What step 4 found for one open delegate.
#[derive(Debug)]
pub(super) enum Child {
    /// The child's records cannot be read, or do not name this delegate as
    /// their parent; the user acknowledges it.
    Unreadable(SessionId),
    /// What the child leaves to the user; empty when it waits only for the
    /// closure of an `always` answer, which session start writes.
    Waiting(Vec<ReconcileEntry>),
    /// The child is settled, and the delegate's outcome carries this.
    Settled(Envelope),
}

/// What recovering a child needs from the resume that runs it.
pub(super) struct Recovery<'a> {
    pub(super) effects: &'a Arc<dyn Effects>,
    pub(super) redactor: &'a Arc<Redactor>,
    pub(super) inspector: &'a dyn Inspector,
    pub(super) grants: &'a dyn Grants,
}

/// What step 4 found across every open delegate.
#[derive(Debug, Default)]
pub(super) struct Children {
    /// By the delegate's op.
    pub(super) delegates: BTreeMap<Op, Child>,
    /// The children's answers that step 3 stored, declined or left pending.
    pub(super) grants: StoredGrants,
}

/// Recovers the child of every delegate in `operations` whose effect is
/// still uncertain.
///
/// # Errors
///
/// Returns the failure of a write to a child; what was written stays valid,
/// and resuming again continues it.
pub(super) fn recover(
    root: &Session,
    layout: &Layout,
    operations: &Operations,
    recovery: &Recovery<'_>,
) -> Result<Children, ResumeError> {
    let mut children = Children::default();
    for tool in operations.tools.values() {
        let Some(id) = tool.child() else {
            continue;
        };
        if tool.state() != ToolState::Uncertain {
            continue;
        }
        let spawned = ParentRef {
            session: root.id,
            op: tool.call.op,
        };
        let recovered = match layout.sibling(id) {
            Some(child) => recover_child(root, &child, id, spawned, recovery)?,
            None => None,
        };
        let child = match recovered {
            Some((child, grants)) => {
                children.grants.extend(grants);
                child
            }
            None => Child::Unreadable(id),
        };
        children.delegates.insert(tool.call.op, child);
    }
    Ok(children)
}

/// Applies steps 2, 3, 5 and 6 to one child, or returns `None` when its
/// records cannot be read. A failure to read is the unreadable row, not an
/// error: the delegate stays open, its cap stays uncertain, and the user
/// acknowledges it.
fn recover_child(
    root: &Session,
    layout: &Layout,
    id: SessionId,
    spawned: ParentRef,
    recovery: &Recovery<'_>,
) -> Result<Option<(Child, StoredGrants)>, ResumeError> {
    let opened = open(
        Arc::clone(recovery.effects),
        Arc::clone(recovery.redactor),
        layout.clone(),
    );
    let Ok(Opened {
        records, writer, ..
    }) = opened
    else {
        return Ok(None);
    };
    if !spawned_by(&records, id, spawned) {
        return Ok(None);
    }
    let payloads = Payloads::new(recovery.effects.as_ref(), layout);
    let Ok(found) = Replay::fold(&records, &payloads) else {
        return Ok(None);
    };
    let mut child = Session {
        writer,
        records,
        id,
    };
    let stored = grants::store_unclosed(&child.records, id, &root.records, recovery.grants);
    copy_closures(&mut child, &root.records)?;
    let entries = settle::operations(
        &mut child,
        &found.operations,
        recovery.inspector,
        &stored.declined_calls,
        BTreeMap::new(),
    )?;
    finish_open_turn(&mut child, &found)?;
    if !entries.is_empty() || !stored.is_empty() {
        return Ok(Some((Child::Waiting(entries), stored)));
    }
    let Ok(settled) = Replay::fold(&child.records, &payloads) else {
        return Ok(None);
    };
    Ok(Some((Child::Settled(envelope(id, &settled)), stored)))
}

/// Whether the child's first header names `session` and `spawned` as its
/// parent, so a directory that belongs to another session is never settled
/// as this delegate's child.
fn spawned_by(records: &[Record], session: SessionId, spawned: ParentRef) -> bool {
    records.iter().find_map(|record| match &record.body {
        RecordBody::Header(header) => {
            Some(header.session == session && header.parent == Some(spawned))
        }
        _ => None,
    }) == Some(true)
}

/// Copies into the child each root closure of one of its answers that no
/// `policy {parent_update}` in the child names yet, verbatim apart from
/// `source`, merging and closing nothing again.
fn copy_closures(child: &mut Session, root: &[Record]) -> Result<(), WriteError> {
    let mut copied: BTreeSet<_> = child
        .records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Policy(policy) if policy.source == ConfigSource::ParentUpdate => {
                policy.from_answer
            }
            _ => None,
        })
        .filter(|answer| answer.session == child.id)
        .map(|answer| answer.seq)
        .collect();
    for record in root {
        let RecordBody::Policy(closure) = &record.body else {
            continue;
        };
        let Some(answer) = closure.from_answer else {
            continue;
        };
        if answer.session != child.id || !copied.insert(answer.seq) {
            continue;
        }
        let copy = child
            .writer
            .append_policy_copy(closure, ConfigSource::ParentUpdate)?;
        child.records.push(copy.record);
    }
    Ok(())
}

/// What a child a crash cut returns once settled: what it had found, the
/// paths it touched, and its totals, interrupted reservations counted as
/// uncertain.
fn envelope(id: SessionId, child: &Replay) -> Envelope {
    let mut paths = touched_paths(&child.operations);
    let paths_omitted = bound(&mut paths);
    Envelope {
        status: EnvelopeStatus::Interrupted,
        findings: Spill::Inline(last_findings(&child.conversation)),
        paths,
        paths_omitted,
        transcript: id,
        usage: total_usage(&child.operations),
        cost_usd: Cost {
            charged: child.ledger.charged,
            uncertain: child.ledger.uncertain,
        },
    }
}

/// Every path the child's outcomes record as touched, each once, in the
/// order they were first touched.
fn touched_paths(operations: &Operations) -> Vec<PathRef> {
    let mut seen = BTreeSet::new();
    operations
        .tools
        .values()
        .filter_map(|tool| tool.outcome.as_ref()?.touched.as_ref())
        .flatten()
        .filter(|touched| seen.insert(&touched.path))
        .map(|touched| touched.path.clone())
        .collect()
}

/// The text of the child's last assistant message.
fn last_findings(conversation: &[Message]) -> String {
    let Some(message) = conversation
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::Assistant)
    else {
        return String::new();
    };
    let texts: Vec<&str> = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    texts.join("\n")
}

/// The usage every attempt the child made reported.
fn total_usage(operations: &Operations) -> Usage {
    operations
        .requests
        .values()
        .flat_map(BTreeMap::values)
        .filter_map(|attempt| attempt.outcome.as_ref())
        .fold(Usage::default(), |total, outcome| {
            super::add_usage(total, outcome.usage)
        })
}
