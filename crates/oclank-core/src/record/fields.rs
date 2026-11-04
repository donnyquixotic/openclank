//! The writer's view of each record type's fields.
//!
//! A field is presentation, which the redactor may change; executable, which
//! is never altered and is refused if it carries a credential; or identity.
//! These functions name the first two, and the fields a payload may hold.
//! Each `match` is exhaustive, so a new record type has to place its fields.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::Value;

use super::{
    AttachmentBody, Binding, Bindings, JsonObject, PayloadRef, Policy, RecordBody, Spill,
    StoredBlock, ToolOutcome,
};

/// A value a payload file can hold.
trait PayloadBody {
    /// The bytes a payload would hold.
    fn bytes(&self) -> Result<Cow<'_, [u8]>, serde_json::Error>;

    /// Whether the value would read back as a reference, which only a JSON
    /// value can: those come from the model, so one could forge a reference.
    fn reads_as_reference(&self) -> bool {
        false
    }
}

impl PayloadBody for String {
    fn bytes(&self) -> Result<Cow<'_, [u8]>, serde_json::Error> {
        Ok(Cow::Borrowed(self.as_bytes()))
    }
}

impl PayloadBody for JsonObject {
    fn bytes(&self) -> Result<Cow<'_, [u8]>, serde_json::Error> {
        serde_json::to_vec(self).map(Cow::Owned)
    }

    fn reads_as_reference(&self) -> bool {
        PayloadRef::deserialize(self).is_ok()
    }
}

impl PayloadBody for Value {
    fn bytes(&self) -> Result<Cow<'_, [u8]>, serde_json::Error> {
        serde_json::to_vec(self).map(Cow::Owned)
    }

    fn reads_as_reference(&self) -> bool {
        PayloadRef::deserialize(self).is_ok()
    }
}

/// A field the writer can move to a payload file.
pub(super) trait Spillable {
    /// The bytes a payload would hold, unless the field already is one.
    fn inline_bytes(&self) -> Result<Option<Cow<'_, [u8]>>, serde_json::Error>;

    /// Whether the inline value would read back as a reference.
    fn reads_as_reference(&self) -> bool;

    /// Replaces the field by a reference to its payload.
    fn spill(&mut self, reference: PayloadRef);
}

impl<T: PayloadBody> Spillable for Spill<T> {
    fn inline_bytes(&self) -> Result<Option<Cow<'_, [u8]>>, serde_json::Error> {
        match self {
            Self::Inline(value) => value.bytes().map(Some),
            Self::Spilled(_) => Ok(None),
        }
    }

    fn reads_as_reference(&self) -> bool {
        matches!(self, Self::Inline(value) if value.reads_as_reference())
    }

    fn spill(&mut self, reference: PayloadRef) {
        *self = Self::Spilled(reference);
    }
}

impl Spillable for AttachmentBody {
    fn inline_bytes(&self) -> Result<Option<Cow<'_, [u8]>>, serde_json::Error> {
        Ok(match self {
            Self::Content(text) => Some(Cow::Borrowed(text.as_bytes())),
            Self::Payload(_) => None,
        })
    }

    fn reads_as_reference(&self) -> bool {
        false
    }

    fn spill(&mut self, reference: PayloadRef) {
        *self = Self::Payload(reference);
    }
}

/// A spillable field and the key suffix of its payload.
pub(super) struct Slot<'a> {
    pub(super) field: String,
    pub(super) value: &'a mut dyn Spillable,
}

impl Slot<'_> {
    fn new(field: impl Into<String>, value: &mut dyn Spillable) -> Slot<'_> {
        Slot {
            field: field.into(),
            value,
        }
    }
}

fn block_slot(index: usize, block: &mut StoredBlock) -> Option<Slot<'_>> {
    let field = format!("block-{index}");
    match block {
        StoredBlock::Text { text }
        | StoredBlock::ReasoningSummary { text }
        | StoredBlock::ToolResult { text, .. } => Some(Slot::new(field, text)),
        StoredBlock::ToolUse { args, .. } => Some(Slot::new(field, args)),
        StoredBlock::Opaque { payload, .. } => Some(Slot::new(field, payload)),
        StoredBlock::Image { .. } => None,
    }
}

fn outcome_slots(outcome: &mut ToolOutcome) -> Vec<Slot<'_>> {
    let mut slots = vec![Slot::new("result", &mut outcome.result)];
    if let Some(envelope) = &mut outcome.envelope {
        slots.push(Slot::new("findings", &mut envelope.findings));
    }
    slots
}

/// Every field of `body` a payload may hold; nothing else spills.
pub(super) fn spillable(body: &mut RecordBody) -> Vec<Slot<'_>> {
    match body {
        RecordBody::UserInput(input) => input
            .attachments
            .iter_mut()
            .enumerate()
            .map(|(n, attachment)| Slot::new(format!("attachment-{n}"), &mut attachment.body))
            .collect(),
        RecordBody::ModelOutput(output) => output
            .content
            .iter_mut()
            .enumerate()
            .filter_map(|(n, block)| block_slot(n, block))
            .collect(),
        RecordBody::ToolIntent(intent) => vec![Slot::new("args", &mut intent.args)],
        RecordBody::ToolOutcome(outcome) => outcome_slots(outcome),
        RecordBody::Compaction(compaction) => vec![Slot::new("summary", &mut compaction.summary)],
        RecordBody::Header(_)
        | RecordBody::SegmentClosed(_)
        | RecordBody::Repair(_)
        | RecordBody::Resumed(_)
        | RecordBody::Shutdown(_)
        | RecordBody::Error(_)
        | RecordBody::Title(_)
        | RecordBody::Policy(_)
        | RecordBody::Bindings(_)
        | RecordBody::TurnStarted(_)
        | RecordBody::TurnFinished(_)
        | RecordBody::Command(_)
        | RecordBody::RequestReserved(_)
        | RecordBody::RequestOutcome(_)
        | RecordBody::ToolCall(_)
        | RecordBody::PermissionDecided(_)
        | RecordBody::ApprovalRequested(_)
        | RecordBody::ApprovalAnswered(_)
        | RecordBody::ProcessStarted(_)
        | RecordBody::Reconciled(_)
        | RecordBody::Checkpoint(_)
        | RecordBody::UndoIntent(_)
        | RecordBody::UndoOutcome(_)
        | RecordBody::CompactionStarted(_)
        | RecordBody::CompactionFailed(_) => Vec::new(),
    }
}

const fn spilled<T>(field: &Spill<T>) -> Option<&PayloadRef> {
    match field {
        Spill::Spilled(reference) => Some(reference),
        Spill::Inline(_) => None,
    }
}

const fn block_reference(block: &StoredBlock) -> Option<&PayloadRef> {
    match block {
        StoredBlock::Text { text }
        | StoredBlock::ReasoningSummary { text }
        | StoredBlock::ToolResult { text, .. } => spilled(text),
        StoredBlock::Image { payload, .. } => Some(payload),
        StoredBlock::ToolUse { args, .. } => spilled(args),
        StoredBlock::Opaque { payload, .. } => spilled(payload),
    }
}

/// Every payload `body` references, which is what keeps a payload file from
/// being collected as garbage.
pub(super) fn payload_references(body: &RecordBody) -> Vec<&PayloadRef> {
    match body {
        RecordBody::UserInput(input) => {
            let attachments =
                input
                    .attachments
                    .iter()
                    .filter_map(|attachment| match &attachment.body {
                        AttachmentBody::Payload(reference) => Some(reference),
                        AttachmentBody::Content(_) => None,
                    });
            attachments
                .chain(input.images.iter().map(|image| &image.payload))
                .collect()
        }
        RecordBody::ModelOutput(output) => {
            output.content.iter().filter_map(block_reference).collect()
        }
        RecordBody::ToolIntent(intent) => spilled(&intent.args).into_iter().collect(),
        RecordBody::ToolOutcome(outcome) => {
            let findings = outcome.envelope.as_ref();
            spilled(&outcome.result)
                .into_iter()
                .chain(findings.and_then(|envelope| spilled(&envelope.findings)))
                .collect()
        }
        RecordBody::Compaction(compaction) => spilled(&compaction.summary).into_iter().collect(),
        RecordBody::Header(_)
        | RecordBody::SegmentClosed(_)
        | RecordBody::Repair(_)
        | RecordBody::Resumed(_)
        | RecordBody::Shutdown(_)
        | RecordBody::Error(_)
        | RecordBody::Title(_)
        | RecordBody::Policy(_)
        | RecordBody::Bindings(_)
        | RecordBody::TurnStarted(_)
        | RecordBody::TurnFinished(_)
        | RecordBody::Command(_)
        | RecordBody::RequestReserved(_)
        | RecordBody::RequestOutcome(_)
        | RecordBody::ToolCall(_)
        | RecordBody::PermissionDecided(_)
        | RecordBody::ApprovalRequested(_)
        | RecordBody::ApprovalAnswered(_)
        | RecordBody::ProcessStarted(_)
        | RecordBody::Reconciled(_)
        | RecordBody::Checkpoint(_)
        | RecordBody::UndoIntent(_)
        | RecordBody::UndoOutcome(_)
        | RecordBody::CompactionStarted(_)
        | RecordBody::CompactionFailed(_) => Vec::new(),
    }
}

fn each_inline(text: &mut Spill<String>, visit: &mut dyn FnMut(&mut String)) {
    if let Spill::Inline(text) = text {
        visit(text);
    }
}

fn block_presentation(block: &mut StoredBlock, visit: &mut dyn FnMut(&mut String)) {
    match block {
        StoredBlock::Text { text }
        | StoredBlock::ReasoningSummary { text }
        | StoredBlock::ToolResult { text, .. } => each_inline(text, visit),
        StoredBlock::ToolUse { display, .. } => display.iter_mut().for_each(visit),
        StoredBlock::Image { .. } | StoredBlock::Opaque { .. } => {}
    }
}

fn outcome_presentation(outcome: &mut ToolOutcome, visit: &mut dyn FnMut(&mut String)) {
    each_inline(&mut outcome.result, visit);
    if let Some(error) = &mut outcome.error {
        visit(&mut error.message);
    }
    if let Some(envelope) = &mut outcome.envelope {
        each_inline(&mut envelope.findings, visit);
    }
}

/// Visits every presentation string of `body` that is still inline.
pub(super) fn presentation(body: &mut RecordBody, visit: &mut dyn FnMut(&mut String)) {
    match body {
        RecordBody::Header(header) => header.title.iter_mut().for_each(visit),
        RecordBody::Repair(repair) => visit(&mut repair.dropped_prefix),
        RecordBody::Error(error) => {
            visit(&mut error.class);
            visit(&mut error.message);
        }
        RecordBody::Title(title) => visit(&mut title.text),
        RecordBody::Policy(policy) => policy.sandbox.reason.iter_mut().for_each(visit),
        RecordBody::UserInput(input) => {
            visit(&mut input.text);
            for attachment in &mut input.attachments {
                if let AttachmentBody::Content(content) = &mut attachment.body {
                    visit(content);
                }
            }
        }
        RecordBody::Command(command) => visit(&mut command.args),
        RecordBody::RequestOutcome(outcome) => {
            if let Some(error) = &mut outcome.error {
                visit(&mut error.message);
            }
        }
        RecordBody::ModelOutput(output) => {
            for block in &mut output.content {
                block_presentation(block, visit);
            }
        }
        RecordBody::ToolCall(call) => visit(&mut call.args_display),
        RecordBody::PermissionDecided(decided) => visit(&mut decided.reason),
        RecordBody::ApprovalRequested(requested) => visit(&mut requested.display),
        RecordBody::ToolOutcome(outcome) => outcome_presentation(outcome, visit),
        RecordBody::Reconciled(reconciled) => visit(&mut reconciled.note),
        RecordBody::UndoOutcome(outcome) => {
            for refused in &mut outcome.refused {
                visit(&mut refused.reason);
            }
        }
        RecordBody::Compaction(compaction) => each_inline(&mut compaction.summary, visit),
        RecordBody::SegmentClosed(_)
        | RecordBody::Resumed(_)
        | RecordBody::Shutdown(_)
        | RecordBody::Bindings(_)
        | RecordBody::TurnStarted(_)
        | RecordBody::TurnFinished(_)
        | RecordBody::RequestReserved(_)
        | RecordBody::ApprovalAnswered(_)
        | RecordBody::ToolIntent(_)
        | RecordBody::ProcessStarted(_)
        | RecordBody::Checkpoint(_)
        | RecordBody::UndoIntent(_)
        | RecordBody::CompactionStarted(_)
        | RecordBody::CompactionFailed(_) => {}
    }
}

fn json_strings(value: &Value, visit: &mut dyn FnMut(&str)) {
    match value {
        Value::String(text) => visit(text),
        Value::Array(items) => items.iter().for_each(|item| json_strings(item, visit)),
        Value::Object(object) => object_strings(object, visit),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn object_strings(object: &JsonObject, visit: &mut dyn FnMut(&str)) {
    for (key, value) in object {
        visit(key);
        json_strings(value, visit);
    }
}

fn json_text(value: &Value, visit: &mut dyn FnMut(&str)) {
    visit(&value.to_string());
    json_strings(value, visit);
}

/// Decoded strings find what escaping would hide; the serialized text keeps
/// each key beside its value, which is what an assignment pattern needs.
fn object_text(object: &JsonObject, visit: &mut dyn FnMut(&str)) {
    if let Ok(text) = serde_json::to_string(object) {
        visit(&text);
    }
    object_strings(object, visit);
}

fn policy_text(policy: &Policy, visit: &mut dyn FnMut(&str)) {
    for rule in policy.rules.iter().chain(&policy.deny_rules) {
        object_text(&rule.0, visit);
    }
    policy.protected_paths.iter().for_each(|path| visit(path));
    if let Some(exclusions) = &policy.secret_exclusions {
        exclusions
            .as_slice()
            .iter()
            .for_each(|pattern| visit(pattern.as_str()));
    }
}

fn binding_text(binding: &Binding, visit: &mut dyn FnMut(&str)) {
    visit(&binding.endpoint);
    visit(&binding.model);
}

fn bindings_text(bindings: &Bindings, visit: &mut dyn FnMut(&str)) {
    binding_text(&bindings.planner, visit);
    binding_text(&bindings.implementer, visit);
    binding_text(&bindings.reviewer, visit);
    binding_text(&bindings.session_model, visit);
    visit(&bindings.style);
}

fn block_executable(block: &StoredBlock, visit: &mut dyn FnMut(&str)) {
    match block {
        StoredBlock::ToolUse {
            args: Spill::Inline(args),
            ..
        } => object_text(args, visit),
        StoredBlock::Opaque {
            payload: Spill::Inline(payload),
            ..
        } => json_text(payload, visit),
        StoredBlock::Text { .. }
        | StoredBlock::Image { .. }
        | StoredBlock::ToolUse { .. }
        | StoredBlock::ToolResult { .. }
        | StoredBlock::ReasoningSummary { .. }
        | StoredBlock::Opaque { .. } => {}
    }
}

/// Visits every executable string of `body`, which must stay unaltered and
/// so must already be free of credentials.
pub(super) fn executable(body: &RecordBody, visit: &mut dyn FnMut(&str)) {
    match body {
        RecordBody::Policy(policy) => policy_text(policy, visit),
        RecordBody::Bindings(bindings) => bindings_text(bindings, visit),
        RecordBody::TurnStarted(started) => {
            if let Some(tools) = &started.tools {
                tools.as_slice().iter().for_each(|name| visit(name));
            }
        }
        RecordBody::ToolIntent(intent) => {
            visit(&intent.cwd);
            if let Spill::Inline(args) = &intent.args {
                object_text(args, visit);
            }
        }
        RecordBody::ApprovalAnswered(answered) => {
            if let Some(rule) = &answered.rule {
                object_text(&rule.0, visit);
            }
        }
        RecordBody::ModelOutput(output) => {
            for block in &output.content {
                block_executable(block, visit);
            }
        }
        RecordBody::Header(_)
        | RecordBody::SegmentClosed(_)
        | RecordBody::Repair(_)
        | RecordBody::Resumed(_)
        | RecordBody::Shutdown(_)
        | RecordBody::Error(_)
        | RecordBody::Title(_)
        | RecordBody::TurnFinished(_)
        | RecordBody::UserInput(_)
        | RecordBody::Command(_)
        | RecordBody::RequestReserved(_)
        | RecordBody::RequestOutcome(_)
        | RecordBody::ToolCall(_)
        | RecordBody::PermissionDecided(_)
        | RecordBody::ApprovalRequested(_)
        | RecordBody::ProcessStarted(_)
        | RecordBody::ToolOutcome(_)
        | RecordBody::Reconciled(_)
        | RecordBody::Checkpoint(_)
        | RecordBody::UndoIntent(_)
        | RecordBody::UndoOutcome(_)
        | RecordBody::CompactionStarted(_)
        | RecordBody::Compaction(_)
        | RecordBody::CompactionFailed(_) => {}
    }
}
