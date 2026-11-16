//! Engine query identities and ordering are checked from original records before repair or collection.

use std::borrow::Cow;
use std::collections::BTreeSet;

use super::{
    Answer, Decision, JsonObject, Op, OpenError, Origin, Ownership, Payloads, Record, RecordBody,
    Spill, ToolCall, ToolOutcome, ToolStatus, model_call,
};

mod intent;

/// Why an internal Git check cannot have the recorded provenance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GitQueryIdentityError {
    /// The call has no unique, correctly sequenced opener.
    #[error("opening")]
    Opening,
    /// The parent is not the original offered model-origin remote call.
    #[error("parent")]
    Parent,
    /// The query phase cannot follow the parent's recorded state.
    #[error("order")]
    Order,
    /// Native query fields or their binding differ from the fixed shape.
    #[error("intent")]
    Intent,
    /// The process, outcome or reconciliation claims conflict.
    #[error("outcome")]
    Outcome,
}

type Result<T> = std::result::Result<T, GitQueryIdentityError>;

fn one<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

fn opening(records: &[Record], op: Op) -> Result<&ToolCall> {
    let call = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::ToolCall(call) if call.op == op => Some((record.seq, call)),
        _ => None,
    }))
    .filter(|(seq, _)| *seq == op)
    .ok_or(GitQueryIdentityError::Opening)?;
    if records.iter().any(|record| match &record.body {
        RecordBody::RequestReserved(request) => request.op == op,
        RecordBody::UndoIntent(undo) => undo.op == op,
        RecordBody::CompactionStarted(compaction) => compaction.op == op,
        _ => false,
    }) {
        return Err(GitQueryIdentityError::Opening);
    }
    Ok(call.1)
}

fn queries(records: &[Record], parent: Op) -> Vec<&ToolCall> {
    records.iter().filter_map(|record| match &record.body {
        RecordBody::ToolCall(call)
            if matches!(call.origin, Origin::Engine(origin) if origin.parent == parent) => Some(call),
        _ => None,
    }).collect()
}

fn parent_arguments<'a>(
    records: &'a [Record],
    payloads: &Payloads<'_>,
    parent: &ToolCall,
    query: Op,
) -> Result<Option<Cow<'a, JsonObject>>> {
    let original = model_call::original(records, parent.op, parent, query)
        .filter(|origin| {
            origin
                .turn
                .tools
                .as_ref()
                .is_some_and(|tools| tools.as_slice().iter().any(|name| name == "git"))
        })
        .ok_or(GitQueryIdentityError::Parent)?;
    if !records.iter().any(|record| record.seq == original.turn.policy && record.seq < original.turn_seq
        && matches!(&record.body, RecordBody::Policy(policy) if policy.mode != super::PermissionMode::ReadOnly)) {
        return Err(GitQueryIdentityError::Parent);
    }
    if let Spill::Spilled(reference) = original.args
        && reference.payload.as_str() != format!("{}-block-{}", original.output.0, original.index)
    {
        return Err(GitQueryIdentityError::Parent);
    }
    let arguments = payloads.object(original.args);
    if let Some(arguments) = &arguments
        && (!matches!(
            arguments
                .get("operation")
                .and_then(serde_json::Value::as_str),
            Some("fetch" | "pull" | "push")
        ) || !arguments
            .get("remote")
            .and_then(serde_json::Value::as_str)
            .is_some_and(intent::remote_name))
    {
        return Err(GitQueryIdentityError::Parent);
    }
    Ok(arguments)
}

fn approved(records: &[Record], parent: Op) -> bool {
    let decision = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::PermissionDecided(decision) if decision.op == parent => {
            Some((record.seq, decision))
        }
        _ => None,
    }));
    let prompt = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::ApprovalRequested(prompt) if prompt.op == parent => Some((record.seq, prompt)),
        _ => None,
    }));
    let answer = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::ApprovalAnswered(answer) if answer.op == parent => Some((record.seq, answer)),
        _ => None,
    }));
    let initial_urls = queries(records, parent).get(1).map(|query| query.op);
    let completed = one(records.iter().filter_map(|record| match &record.body {
        RecordBody::ToolOutcome(outcome) if Some(outcome.op) == initial_urls => Some(record.seq),
        _ => None,
    }));
    matches!((completed, decision, prompt, answer), (Some(completed), Some((decided, decision)), Some((shown, prompt)), Some((answered, answer)))
        if decision.decision == Decision::Ask && completed < decided && decided < shown && shown < answered
            && answer.answer == Answer::Yes && answer.intent_hash == prompt.intent_hash)
}

fn complete(records: &[Record], op: Op) -> bool {
    one(records.iter().filter_map(|record| match &record.body {
        RecordBody::ToolOutcome(outcome) if outcome.op == op => Some(outcome),
        _ => None,
    }))
    .is_some_and(|outcome| {
        outcome.status == ToolStatus::Ok
            && outcome.exit == Some(super::Exit::Code(0))
            && outcome
                .process
                .is_some_and(|process| process.reaped && process.ownership == Ownership::Known)
    })
}

fn phase(
    records: &[Record],
    parent: Op,
    query: Op,
    index: usize,
    previous: Option<Op>,
) -> Result<()> {
    let before = &records[..records.partition_point(|record| record.seq < query)];
    if before.iter().rev().find_map(|record| match &record.body {
        RecordBody::Policy(policy) => Some(policy.mode),
        _ => None,
    }) == Some(super::PermissionMode::ReadOnly)
    {
        return Err(GitQueryIdentityError::Order);
    }
    if index >= 4
        || before.iter().any(|record| match &record.body {
            RecordBody::ToolIntent(intent) => intent.op == parent,
            RecordBody::ToolOutcome(outcome) => outcome.op == parent,
            RecordBody::Reconciled(reconciled) => reconciled.op == parent,
            RecordBody::Resumed(_) => record.seq > parent,
            _ => false,
        })
        || previous.is_some_and(|previous| !complete(before, previous))
    {
        return Err(GitQueryIdentityError::Order);
    }
    if index < 2 {
        if before.iter().any(|record| match &record.body {
            RecordBody::PermissionDecided(decision) => decision.op == parent,
            RecordBody::ApprovalRequested(prompt) => prompt.op == parent,
            RecordBody::ApprovalAnswered(answer) => answer.op == parent,
            _ => false,
        }) {
            return Err(GitQueryIdentityError::Order);
        }
    } else if !approved(before, parent) {
        return Err(GitQueryIdentityError::Order);
    }
    Ok(())
}

fn query_outcome(records: &[Record], query: Op) -> Result<()> {
    let mut intent = None;
    let mut started = None;
    let mut outcome = None;
    let mut reconciled: Option<&super::Reconciled> = None;
    for record in records {
        match &record.body {
            RecordBody::ToolIntent(value) if value.op == query => {
                if intent.replace(record.seq).is_some() || record.seq <= query || outcome.is_some()
                {
                    return Err(GitQueryIdentityError::Outcome);
                }
            }
            RecordBody::ProcessStarted(value) if value.op == query => {
                if intent.is_none()
                    || started.replace(value).is_some()
                    || outcome.is_some()
                    || reconciled.is_some()
                    || value.supervisor.pid == 0
                    || value.pgid == 0
                {
                    return Err(GitQueryIdentityError::Outcome);
                }
            }
            RecordBody::ToolOutcome(value) if value.op == query => {
                if outcome.replace(value).is_some()
                    || record.seq <= query
                    || !outcome_shape(value, intent.is_some())
                {
                    return Err(GitQueryIdentityError::Outcome);
                }
                if value.process.is_some_and(|process| process.pgid.is_some()) && started.is_none()
                    || started.is_some()
                        && value.process.is_none()
                        && value.status != ToolStatus::Reconciled
                {
                    return Err(GitQueryIdentityError::Outcome);
                }
                if value.status == ToolStatus::Ok
                    && (value.exit != Some(super::Exit::Code(0))
                        || started.is_none()
                        || value.process.is_none())
                    || value.process.is_some_and(|process| {
                        process.reaped != (process.ownership == Ownership::Known)
                            || process.pgid.is_some_and(|pgid| {
                                started.is_some_and(|started| started.pgid != pgid)
                            })
                    })
                    || (value.status == ToolStatus::Reconciled)
                        != reconciled.is_some_and(|value| value.verdict.is_some())
                {
                    return Err(GitQueryIdentityError::Outcome);
                }
            }
            RecordBody::Reconciled(value) if value.op == query => {
                let valid = if value.verdict.is_some() {
                    intent.is_some() && outcome.is_none()
                } else {
                    outcome.is_some_and(|outcome| {
                        outcome
                            .process
                            .is_some_and(|process| process.ownership == Ownership::Unknown)
                    })
                };
                if !valid || reconciled.replace(value).is_some() {
                    return Err(GitQueryIdentityError::Outcome);
                }
            }
            RecordBody::PermissionDecided(value) if value.op == query => {
                return Err(GitQueryIdentityError::Order);
            }
            RecordBody::ApprovalRequested(value) if value.op == query => {
                return Err(GitQueryIdentityError::Order);
            }
            RecordBody::ApprovalAnswered(value) if value.op == query => {
                return Err(GitQueryIdentityError::Order);
            }
            _ => {}
        }
    }
    Ok(())
}

fn outcome_shape(outcome: &ToolOutcome, has_intent: bool) -> bool {
    outcome.capture.is_none()
        && outcome.touched.is_none()
        && outcome.edit.is_none()
        && outcome.envelope.is_none()
        && matches!(outcome.result, Spill::Inline(_))
        && if has_intent {
            matches!(
                outcome.status,
                ToolStatus::Ok
                    | ToolStatus::Error
                    | ToolStatus::Timeout
                    | ToolStatus::Cancelled
                    | ToolStatus::Reconciled
            )
        } else {
            outcome.status == ToolStatus::NotExecuted
                && outcome.reason == Some(super::DenyReason::Resumed)
                && outcome.process.is_none()
                && outcome.exit.is_none()
        }
}

fn validate_parent(records: &[Record], payloads: &Payloads<'_>, parent: Op) -> Result<()> {
    let parent_call = opening(records, parent)?;
    if parent_call.tool != "git" || !matches!(parent_call.origin, Origin::Model { .. }) {
        return Err(GitQueryIdentityError::Parent);
    }
    let queries = queries(records, parent);
    for (index, query) in queries.iter().enumerate() {
        opening(records, query.op)?;
        if query.op <= parent
            || query.tool != "git"
            || !query.call_id.is_empty()
            || !query.args_display.is_empty()
        {
            return Err(GitQueryIdentityError::Opening);
        }
        let arguments = parent_arguments(records, payloads, parent_call, query.op)?;
        phase(
            records,
            parent,
            query.op,
            index,
            index.checked_sub(1).map(|previous| queries[previous].op),
        )?;
        intent::validate(records, query.op, index, arguments.as_deref(), &queries)?;
        query_outcome(records, query.op)?;
    }
    if let Some(record) = records.iter().find(
        |record| matches!(&record.body, RecordBody::ToolIntent(intent) if intent.op == parent),
    ) && (queries.len() != 4
        || queries.iter().any(|query| {
            query.op >= record.seq
                || !complete(
                    &records[..records.partition_point(|candidate| candidate.seq < record.seq)],
                    query.op,
                )
        }))
    {
        return Err(GitQueryIdentityError::Order);
    }
    Ok(())
}

pub(super) fn validate(
    records: &[Record],
    payloads: &Payloads<'_>,
) -> std::result::Result<(), OpenError> {
    let parents: BTreeSet<_> = records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::ToolCall(call) => match call.origin {
                Origin::Engine(origin) => Some(origin.parent),
                Origin::User | Origin::Model { .. } => None,
            },
            _ => None,
        })
        .collect();
    let session = records
        .iter()
        .find_map(|record| match &record.body {
            RecordBody::Header(header) => Some(header.session),
            _ => None,
        })
        .ok_or(OpenError::NoSession)?;
    for parent in parents {
        validate_parent(records, payloads, parent).map_err(|kind| {
            OpenError::InconsistentGitQuery {
                session,
                parent,
                kind,
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
