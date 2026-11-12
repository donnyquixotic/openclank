//! Recovering the child sessions that open delegates spawned.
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
use super::{
    GrantStores, Inspector, ResumeError, Session, bound, finish_open_turn, read_proof, settle,
};
use crate::provider::{ContentBlock, Message, MessageRole};
use crate::record::replay::Payloads;
use crate::record::{
    ConfigSource, Effects, Envelope, EnvelopeStatus, Layout, LedgerOverflow, Op, Opened,
    Operations, ParentRef, PathRef, ReconcileEntry, Record, RecordBody, Replay, SessionId, Spill,
    ToolState, Usage, WriteError, open,
};
use crate::redact::Redactor;

/// What recovery found for one open delegate.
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
    pub(super) grants: &'a dyn GrantStores,
}

/// What recovery found across every open delegate.
#[derive(Default)]
pub(super) struct Children {
    pub(super) automatic_closures: usize,
    /// By the delegate's op.
    pub(super) delegates: BTreeMap<Op, Child>,
    /// The children's unclosed `always` answers: stored, declined or left
    /// pending.
    pub(super) grants: StoredGrants,
    /// The children whose delegates stay open, held under their locks so
    /// the user's settlements are written in them.
    pub(super) open: BTreeMap<SessionId, OpenChild>,
}

/// A child whose delegate is still open, with its writer and its fold.
pub(super) struct OpenChild {
    pub(super) session: Session,
    pub(super) replay: Replay,
    /// The delegate's op in the root.
    delegate: Op,
}

/// Failures while copying closures or completing a child's delegate.
#[derive(Debug, thiserror::Error)]
pub(super) enum CompletionError {
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Ledger(#[from] LedgerOverflow),
}

/// What recovering one readable child found.
struct Recovered {
    automatic_closures: usize,
    child: Child,
    grants: StoredGrants,
    open: Option<OpenChild>,
}

impl OpenChild {
    /// Copies any root closure the child lacks, folds the child again and,
    /// once it is clean, settles its delegate in `root`. Clean means that
    /// `listed`, whether the user still has an entry of this child, is
    /// false and every `always` answer in the child is closed and copied.
    /// Returns whether the delegate was settled.
    ///
    /// # Errors
    ///
    /// Returns the failure of a write; the delegate then stays open, and
    /// the next resume settles it from what was written.
    pub(super) fn settle_if_clean(
        &mut self,
        root: &mut Session,
        listed: bool,
    ) -> Result<bool, CompletionError> {
        copy_closures(&mut self.session, &root.records)?;
        self.replay = Replay::fold(&self.session.records, &self.session.writer.payloads())?;
        if listed || grants::has_unclosed(&self.session.records, self.session.id(), &root.records) {
            return Ok(false);
        }
        // Once the outcome exists the child is never read again, so every
        // record in it must be durable first.
        self.session.writer.sync_pending()?;
        let envelope = envelope(self.session.id(), &self.replay);
        root.append(RecordBody::ToolOutcome(settle::delegated(
            self.delegate,
            envelope,
        )))?;
        Ok(true)
    }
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
            session: root.id(),
            op: tool.call.op,
        };
        let recovered = match layout.sibling(id) {
            Some(child) => recover_child(root, &child, id, spawned, recovery)?,
            None => None,
        };
        let child = match recovered {
            Some(recovered) => {
                children.automatic_closures += recovered.automatic_closures;
                children.grants.extend(recovered.grants);
                if let Some(open) = recovered.open {
                    children.open.insert(id, open);
                }
                recovered.child
            }
            None => Child::Unreadable(id),
        };
        children.delegates.insert(tool.call.op, child);
    }
    Ok(children)
}

/// Replays one child, stores its unclosed `always` rules, settles its open
/// operations and closes its open turn, or returns `None` when its
/// records cannot be read. A failure to read is the unreadable row, not an
/// error: the delegate stays open, its cap stays uncertain, and the user
/// acknowledges it.
fn recover_child(
    root: &Session,
    layout: &Layout,
    id: SessionId,
    spawned: ParentRef,
    recovery: &Recovery<'_>,
) -> Result<Option<Recovered>, ResumeError> {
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
    let proven_reads = read_proof::child(
        &records,
        &payloads,
        &found.operations,
        &root.records,
        spawned,
    );
    let original_len = records.len();
    let mut child = Session { writer, records };
    let stored = grants::store_unclosed(&child.records, id, &root.records, recovery.grants);
    copy_closures(&mut child, &root.records)?;
    let entries = settle::operations(
        &mut child,
        &found.operations,
        recovery.inspector,
        &stored.declined_calls,
        BTreeMap::new(),
        &proven_reads,
    )?;
    finish_open_turn(&mut child, &found)?;
    let automatic_closures = super::closures(&child.records[original_len..]);
    let Ok(settled) = Replay::fold(&child.records, &payloads) else {
        return Ok(None);
    };
    if entries.is_empty() && stored.is_empty() {
        // The delegate's outcome ends every reading of the child, so what
        // this step wrote in it must be durable first.
        child.writer.sync_pending()?;
        return Ok(Some(Recovered {
            automatic_closures,
            child: Child::Settled(envelope(id, &settled)),
            grants: stored,
            open: None,
        }));
    }
    Ok(Some(Recovered {
        automatic_closures,
        child: Child::Waiting(entries),
        grants: stored,
        open: Some(OpenChild {
            session: child,
            replay: settled,
            delegate: spawned.op,
        }),
    }))
}

/// Whether the child's first header names `session` and `spawned` as its
/// parent, so a directory that belongs to another session is never settled
/// as this delegate's child.
fn spawned_by(records: &[Record], session: SessionId, spawned: ParentRef) -> bool {
    records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Header(header) => {
                Some(header.session == session && header.parent == Some(spawned))
            }
            _ => None,
        })
        .is_some_and(|matches| matches)
}

/// Copies into the child each root closure of one of its answers that no
/// `policy {parent_update}` in the child names yet, verbatim apart from
/// `source`, merging and closing nothing again.
pub(super) fn copy_closures(child: &mut Session, root: &[Record]) -> Result<(), WriteError> {
    let mut copied: BTreeSet<_> = child
        .records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Policy(policy) if policy.source == ConfigSource::ParentUpdate => {
                policy.from_answer
            }
            _ => None,
        })
        .filter(|answer| answer.session == child.id())
        .map(|answer| answer.seq)
        .collect();
    for record in root {
        let RecordBody::Policy(closure) = &record.body else {
            continue;
        };
        let Some(answer) = closure.from_answer else {
            continue;
        };
        if answer.session != child.id() || !copied.insert(answer.seq) {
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
        cost_usd: child.ledger.into(),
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
            total.saturating_add(outcome.usage)
        })
}
