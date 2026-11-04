//! Rebuilding the engine's state from the records alone.
//!
//! What a resumed model sees is this fold and nothing else, so it is pure: it
//! executes nothing, and a payload that cannot be read degrades to a visible
//! marker instead of a rerun.

mod blocks;
mod ledger;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod operations;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use blocks::{attachment_text, image_block, stored_block, user_text};
pub use ledger::{Ledger, LedgerOverflow};
pub use operations::{
    Attempt, CompactionOperation, Operations, ToolOperation, ToolState, UncalledToolUse,
    UndoOperation,
};

use super::{
    Bindings, Compaction, ContentHash, Effects, Layout, ModelOutput, Origin, PayloadRef, Policy,
    Purpose, Record, RecordBody, Seq, ToolCall, ToolOutcome, ToolStatus, UserInput,
};
use crate::provider::{ContentBlock, Message, MessageRole};

/// What a tool result says when its call's arguments can no longer be read.
const ARGUMENTS_UNAVAILABLE: &str = "arguments unavailable after resume";

/// Reads payload files for the fold.
pub struct Payloads<'a> {
    effects: &'a dyn Effects,
    layout: &'a Layout,
}

impl<'a> Payloads<'a> {
    /// A reader over the session in `layout`.
    #[must_use]
    pub const fn new(effects: &'a dyn Effects, layout: &'a Layout) -> Self {
        Self { effects, layout }
    }

    /// The payload's bytes, if they are there and still what was recorded.
    /// Altered bytes are no more usable than absent ones.
    fn read(&self, reference: &PayloadRef) -> Option<Vec<u8>> {
        let limit = reference.bytes.checked_add(1)?;
        let mut reader = self
            .effects
            .open_read(&self.layout.payload(&reference.payload))
            .ok()?
            .take(limit);
        let mut chunk = [0; 8 * 1024];
        let mut bytes = Vec::new();
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => bytes.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
        (u64::try_from(bytes.len()).ok()? == reference.bytes
            && ContentHash::of(&bytes) == reference.hash)
            .then_some(bytes)
    }
}

/// The state the records rebuild.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Replay {
    /// What a model would be sent, and nothing else.
    pub conversation: Vec<Message>,
    /// Inputs listed in no turn, in order.
    pub queued_inputs: Vec<Seq>,
    pub policy: Option<(Seq, Policy)>,
    pub bindings: Option<(Seq, Bindings)>,
    /// 0 before the first turn.
    pub turn: u32,
    /// A turn a crash cut, with no `turn_finished`.
    pub open_turn: Option<u32>,
    pub last_seq: Option<Seq>,
    /// Payloads that could not be read, each listed once.
    pub payloads_missing: Vec<String>,
    pub operations: Operations,
    pub ledger: Ledger,
}

/// A message and the record that produced it, which a compaction selects by.
struct Entry {
    seq: Seq,
    message: Message,
}

#[derive(Default)]
struct Fold<'r> {
    entries: Vec<Entry>,
    inputs: BTreeMap<Seq, &'r UserInput>,
    delivered: BTreeSet<Seq>,
    purposes: BTreeMap<Seq, Purpose>,
    calls: BTreeMap<Seq, &'r ToolCall>,
    /// Call ids already placed, because one id may carry only one tool use.
    tool_uses: BTreeSet<String>,
    /// Call ids already answered, because one id may carry only one result.
    tool_results: BTreeSet<String>,
    /// Calls whose arguments are gone, which their results have to say.
    unavailable: BTreeSet<String>,
    missing: BTreeSet<String>,
    state: Replay,
}

impl<'r> Fold<'r> {
    fn push(&mut self, seq: Seq, role: MessageRole, content: Vec<ContentBlock>) {
        if !content.is_empty() {
            let message = Message { role, content };
            self.entries.push(Entry { seq, message });
        }
    }

    fn deliver(&mut self, seq: Seq, payloads: &Payloads<'_>) {
        if !self.delivered.insert(seq) {
            return;
        }
        let Some(input) = self.inputs.get(&seq).copied() else {
            return;
        };
        let mut content = vec![ContentBlock::Text {
            text: input.text.clone(),
        }];
        for attachment in &input.attachments {
            content.push(attachment_text(attachment, payloads, &mut self.missing));
        }
        for image in &input.images {
            content.push(image_block(image, payloads, &mut self.missing));
        }
        self.push(seq, MessageRole::User, content);
    }

    fn model_output(&mut self, seq: Seq, output: &ModelOutput, payloads: &Payloads<'_>) {
        if self.purposes.get(&output.op) != Some(&Purpose::Turn) {
            return;
        }
        self.state.operations.tool_uses(seq, &output.content);
        let content: Vec<ContentBlock> = output
            .content
            .iter()
            .filter_map(|block| {
                stored_block(
                    block,
                    payloads,
                    &mut self.tool_uses,
                    &mut self.unavailable,
                    &mut self.missing,
                )
            })
            .collect();
        self.push(seq, MessageRole::Assistant, content);
    }

    fn tool_outcome(&mut self, seq: Seq, outcome: &ToolOutcome, payloads: &Payloads<'_>) {
        let Some(call) = self.calls.get(&outcome.op).copied() else {
            return;
        };
        let text = user_text(&outcome.result, payloads, &mut self.missing);
        match call.origin {
            Origin::User => {
                let ran = ContentBlock::Text {
                    text: format!("[you ran: {}]", call.args_display),
                };
                self.push(
                    seq,
                    MessageRole::User,
                    vec![ran, ContentBlock::Text { text }],
                );
            }
            Origin::Model { .. } => {
                if !self.tool_results.insert(call.call_id.clone()) {
                    return;
                }
                let unavailable = self.unavailable.contains(&call.call_id);
                let result = ContentBlock::ToolResult {
                    tool_use_id: call.call_id.clone(),
                    text: if unavailable {
                        ARGUMENTS_UNAVAILABLE.to_owned()
                    } else {
                        text
                    },
                    is_error: unavailable || outcome.status != ToolStatus::Ok,
                };
                self.push(seq, MessageRole::Tool, vec![result]);
            }
        }
    }

    /// Puts the summary where the first omitted message was.
    fn compaction(&mut self, seq: Seq, compaction: &Compaction, payloads: &Payloads<'_>) {
        let omitted = |entry_seq: Seq| {
            compaction
                .omitted
                .iter()
                .any(|[from, to]| (*from..=*to).contains(&entry_seq))
        };
        let position = self
            .entries
            .iter()
            .position(|entry| omitted(entry.seq))
            .unwrap_or(self.entries.len());
        self.entries.retain(|entry| !omitted(entry.seq));
        let summary = user_text(&compaction.summary, payloads, &mut self.missing);
        let note = Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: format!("[summary of the earlier conversation]\n{summary}"),
            }],
        };
        let position = position.min(self.entries.len());
        self.entries.insert(position, Entry { seq, message: note });
    }

    fn record(&mut self, record: &'r Record, payloads: &Payloads<'_>) {
        let seq = record.seq;
        self.state.operations.record(&record.body);
        match &record.body {
            RecordBody::UserInput(input) => {
                self.inputs.insert(seq, input);
            }
            RecordBody::TurnStarted(started) => {
                for input in &started.inputs {
                    self.deliver(*input, payloads);
                }
                self.state.turn = self.state.turn.max(started.turn);
                self.state.open_turn = Some(started.turn);
            }
            RecordBody::TurnFinished(_) => self.state.open_turn = None,
            RecordBody::RequestReserved(reserved) => {
                self.purposes.entry(reserved.op).or_insert(reserved.purpose);
            }
            RecordBody::ModelOutput(output) => self.model_output(seq, output, payloads),
            RecordBody::ToolCall(call) => {
                self.calls.insert(call.op, call);
            }
            RecordBody::ToolOutcome(outcome) => self.tool_outcome(seq, outcome, payloads),
            RecordBody::Compaction(compaction) => self.compaction(seq, compaction, payloads),
            RecordBody::Policy(policy) => self.state.policy = Some((seq, policy.clone())),
            RecordBody::Bindings(bindings) => self.state.bindings = Some((seq, bindings.clone())),
            RecordBody::Header(_)
            | RecordBody::SegmentClosed(_)
            | RecordBody::Repair(_)
            | RecordBody::Resumed(_)
            | RecordBody::Shutdown(_)
            | RecordBody::Error(_)
            | RecordBody::Title(_)
            | RecordBody::Command(_)
            | RecordBody::RequestOutcome(_)
            | RecordBody::PermissionDecided(_)
            | RecordBody::ApprovalRequested(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ProcessStarted(_)
            | RecordBody::Reconciled(_)
            | RecordBody::Checkpoint(_)
            | RecordBody::UndoIntent(_)
            | RecordBody::UndoOutcome(_)
            | RecordBody::CompactionStarted(_)
            | RecordBody::CompactionFailed(_) => {}
        }
        self.state.last_seq = Some(seq);
    }

    fn finish(mut self) -> Result<Replay, LedgerOverflow> {
        self.state.operations.settle_uncalled();
        self.state.ledger = Ledger::of(&self.state.operations)?;
        self.state.conversation = self.entries.into_iter().map(|e| e.message).collect();
        self.state.queued_inputs = self
            .inputs
            .keys()
            .filter(|seq| !self.delivered.contains(seq))
            .copied()
            .collect();
        self.state.payloads_missing = self.missing.into_iter().collect();
        Ok(self.state)
    }
}

impl Replay {
    /// Folds `records`, in order, into the state they describe.
    ///
    /// # Errors
    ///
    /// Returns [`LedgerOverflow`] when the recorded spending passes the range
    /// of money, which no real session reaches.
    pub fn fold(records: &[Record], payloads: &Payloads<'_>) -> Result<Self, LedgerOverflow> {
        let mut fold = Fold::default();
        for record in records {
            fold.record(record, payloads);
        }
        fold.finish()
    }
}

#[cfg(test)]
mod tests;
