//! Presentation evidence comes only from the listed entry's retained owner.

use std::borrow::Cow;

use super::ResumedSession;
use crate::record::{JsonObject, ReconcileEntry, ReconcileKind, ToolOperation};

/// The owning operation and its validated arguments, when their payload remains readable.
pub struct ReconcileDetails<'a> {
    /// Borrowed from the root or the retained child named by the entry.
    pub operation: &'a ToolOperation,
    /// Missing or invalid spilled arguments remain unavailable.
    pub arguments: Option<Cow<'a, JsonObject>>,
}

impl ResumedSession {
    /// Reads presentation evidence for a currently listed tool entry without resolving paths.
    #[must_use]
    pub fn reconcile_details(&self, entry: &ReconcileEntry) -> Option<ReconcileDetails<'_>> {
        if !self.reconcile.contains(entry)
            || !matches!(
                entry.kind,
                ReconcileKind::UncertainEffect | ReconcileKind::Ownership
            )
        {
            return None;
        }
        let (session, replay) = if entry.session == self.session.id() {
            (&self.session, &self.replay)
        } else {
            let child = self.children.get(&entry.session)?;
            (&child.session, &child.replay)
        };
        let operation = replay.operations.tools.get(&entry.op?)?;
        let arguments = operation
            .intent
            .as_ref()
            .and_then(|intent| session.writer.payloads().object(&intent.args));
        Some(ReconcileDetails {
            operation,
            arguments,
        })
    }
}
