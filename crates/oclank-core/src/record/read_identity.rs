//! Refuses unusable read-operation identities before opening can mutate a session.

use super::read_intent::is_read_name;
use super::{Op, OpenError, Record, RecordBody, Seq, ToolIntent};
use std::collections::BTreeSet;

/// Why an original read operation cannot support reconciliation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReadIdentityErrorKind {
    /// No call declares the intent's operation id.
    #[error("missing_opening")]
    MissingOpening,
    /// The call is repeated or its own sequence differs from its operation id.
    #[error("conflicting_opening")]
    ConflictingOpening,
    /// The opening does not precede every intent.
    #[error("intent_before_opening")]
    IntentBeforeOpening,
    /// A request, undo or compaction also claims the operation id.
    #[error("other_operation_kind")]
    OtherOperationKind,
    /// An intent also claims a child session or budget.
    #[error("delegation_claim")]
    DelegationClaim,
}

pub(super) fn candidates(records: &[Record]) -> BTreeSet<Op> {
    let mut mentioned: BTreeSet<_> = records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::ToolCall(call) if is_read_name(&call.tool) => Some(call.op),
            RecordBody::ToolIntent(intent)
                if is_read_name(&intent.tool) || intent.read_execution.is_some() =>
            {
                Some(intent.op)
            }
            _ => None,
        })
        .collect();
    mentioned.retain(|op| intents(records, *op).next().is_some());
    mentioned
}

fn intents(records: &[Record], op: Op) -> impl Iterator<Item = (Seq, &ToolIntent)> {
    records.iter().filter_map(move |record| match &record.body {
        RecordBody::ToolIntent(intent) if intent.op == op => Some((record.seq, intent)),
        _ => None,
    })
}

fn failure(records: &[Record], op: Op) -> Option<ReadIdentityErrorKind> {
    let mut openings = records
        .iter()
        .filter(|record| matches!(&record.body, RecordBody::ToolCall(call) if call.op == op));
    let Some(opening) = openings.next() else {
        return Some(ReadIdentityErrorKind::MissingOpening);
    };
    if openings.next().is_some() || opening.seq != op {
        return Some(ReadIdentityErrorKind::ConflictingOpening);
    }
    if intents(records, op).any(|(seq, _)| seq <= opening.seq) {
        return Some(ReadIdentityErrorKind::IntentBeforeOpening);
    }
    if records.iter().any(|record| match &record.body {
        RecordBody::RequestReserved(request) => request.op == op && request.attempt == 1,
        RecordBody::UndoIntent(undo) => undo.op == op,
        RecordBody::CompactionStarted(compaction) => compaction.op == op,
        _ => false,
    }) {
        return Some(ReadIdentityErrorKind::OtherOperationKind);
    }
    if intents(records, op).any(|(_, intent)| {
        intent.child.flatten().is_some() || intent.child_budget_usd.flatten().is_some()
    }) {
        return Some(ReadIdentityErrorKind::DelegationClaim);
    }
    None
}

pub(super) fn validate(records: &[Record]) -> Result<(), OpenError> {
    let Some(Record {
        body: RecordBody::Header(header),
        ..
    }) = records.first()
    else {
        return Err(OpenError::NoSession);
    };
    for op in candidates(records) {
        if let Some(kind) = failure(records, op) {
            return Err(OpenError::InconsistentRead {
                session: header.session,
                op,
                kind,
            });
        }
    }
    Ok(())
}
