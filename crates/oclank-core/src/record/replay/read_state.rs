//! Original read intent and terminal evidence govern recovery despite projection loss.

use super::{Operations, ToolState};
use crate::record::read_identity::candidates;
use crate::record::{Op, Ownership, Record, RecordBody};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OriginalReadState {
    Settled,
    OwnershipUnknown,
    ReconciledWithoutOutcome,
    Uncertain,
}

impl OriginalReadState {
    pub(super) const fn tool_state(self) -> ToolState {
        match self {
            Self::Settled => ToolState::Settled,
            Self::OwnershipUnknown => ToolState::OwnershipUnknown,
            Self::ReconciledWithoutOutcome => ToolState::ReconciledWithoutOutcome,
            Self::Uncertain => ToolState::Uncertain,
        }
    }
}

fn original_state(records: &[Record], op: Op) -> OriginalReadState {
    let mut outcomes = None;
    let mut acknowledged = false;
    let mut verdict = false;
    for record in records {
        match &record.body {
            RecordBody::ToolOutcome(outcome) if outcome.op == op => {
                let unknown = outcomes == Some(Ownership::Unknown)
                    || outcome
                        .process
                        .is_some_and(|process| process.ownership == Ownership::Unknown);
                outcomes = Some(if unknown {
                    Ownership::Unknown
                } else {
                    Ownership::Known
                });
            }
            RecordBody::Reconciled(reconciled) if reconciled.op == op && record.seq > op => {
                acknowledged = true;
                verdict |= reconciled.verdict.is_some();
            }
            _ => {}
        }
    }
    match outcomes {
        Some(Ownership::Unknown) if !acknowledged => OriginalReadState::OwnershipUnknown,
        Some(Ownership::Known | Ownership::Unknown) => OriginalReadState::Settled,
        None if verdict => OriginalReadState::ReconciledWithoutOutcome,
        None => OriginalReadState::Uncertain,
    }
}

pub(super) fn apply(operations: &mut Operations, records: &[Record]) {
    for op in candidates(records) {
        if let Some(tool) = operations.tools.get_mut(&op) {
            tool.set_read_state(original_state(records, op));
        }
    }
}
