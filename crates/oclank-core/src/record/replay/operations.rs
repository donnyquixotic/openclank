//! Where every operation stands, by the transition table resume settles.
//!
//! An operation is open until its terminal record exists. These types hold
//! what the records say about each one; deciding what to write is resume's.

use std::collections::{BTreeMap, BTreeSet};

use super::read_state::OriginalReadState;

use super::super::{
    Answer, CompactionStarted, ContentHash, Decision, Op, Origin, Ownership, PermissionDecided,
    ProcessStarted, Reconciled, RecordBody, RequestOutcome, RequestReserved, SandboxKind, Seq,
    SessionId, StoredBlock, ToolCall, ToolIntent, ToolOutcome, UndoIntent, UndoOutcome,
};

/// The tools whose effects stay inside the worktree and the session's own
/// directories however they run.
const CONFINED_TOOLS: [&str; 2] = ["edit", "write"];

/// The tools that run a command, which can outlive the engine.
const COMMAND_TOOLS: [&str; 2] = ["shell", "user_shell"];

/// What the records hold for one tool operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolOperation {
    read_state: Option<OriginalReadState>,
    pub call: ToolCall,
    pub decision: Option<PermissionDecided>,
    /// The intent hash the approval prompt showed, once one was shown.
    pub prompted: Option<ContentHash>,
    pub answer: Option<Answer>,
    pub intent: Option<ToolIntent>,
    pub process: Option<ProcessStarted>,
    /// The `reconciled` that counts: the first with a verdict, else the
    /// first.
    pub reconciled: Option<Reconciled>,
    pub outcome: Option<ToolOutcome>,
}

/// Where a tool operation stands, one variant per row of the transition
/// table, plus the settled state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolState {
    /// The terminal record exists and nothing about it is open.
    Settled,
    /// Only the `tool_call` exists.
    NotEvaluated,
    /// A deny was decided and its outcome is missing.
    Denied,
    /// An ask was decided and no prompt was shown.
    NotPrompted,
    /// The prompt was shown and never answered.
    AwaitingApproval,
    /// The user said no and the outcome is missing.
    Refused,
    /// The prompt expired and the outcome is missing.
    Expired,
    /// The call was allowed or approved and never started.
    NotStarted,
    /// The intent exists without an outcome: the effect may or may not have
    /// happened.
    Uncertain,
    /// The user settled the effect and its outcome is missing.
    ReconciledWithoutOutcome,
    /// The outcome says something may have outlived the process, and nobody
    /// has acknowledged it.
    OwnershipUnknown,
}

impl ToolOperation {
    const fn new(call: ToolCall) -> Self {
        Self {
            read_state: None,
            call,
            decision: None,
            prompted: None,
            answer: None,
            intent: None,
            process: None,
            reconciled: None,
            outcome: None,
        }
    }

    /// Takes in a `reconciled`. The first one with a verdict counts, and any
    /// one resolves ownership, so a duplicate changes nothing.
    fn reconcile(&mut self, reconciled: &Reconciled) {
        let counted = self.reconciled.as_ref();
        if counted.is_none_or(|counted| counted.verdict.is_none() && reconciled.verdict.is_some()) {
            self.reconciled = Some(reconciled.clone());
        }
    }

    /// The row of the transition table this operation is in.
    #[must_use]
    pub fn state(&self) -> ToolState {
        if let Some(state) = self.read_state {
            return state.tool_state();
        }
        if let Some(outcome) = &self.outcome {
            let unknown = outcome
                .process
                .is_some_and(|process| process.ownership == Ownership::Unknown);
            return if unknown && self.reconciled.is_none() {
                ToolState::OwnershipUnknown
            } else {
                ToolState::Settled
            };
        }
        if self.intent.is_some() {
            // An acknowledgement cannot stand in for a verdict.
            let verdict = self.reconciled.as_ref().and_then(|r| r.verdict);
            return if verdict.is_some() {
                ToolState::ReconciledWithoutOutcome
            } else {
                ToolState::Uncertain
            };
        }
        match (
            self.answer,
            self.prompted.is_some(),
            self.decision.as_ref().map(|d| d.decision),
        ) {
            (Some(Answer::No), ..) => ToolState::Refused,
            (Some(Answer::Expired), ..) => ToolState::Expired,
            (Some(Answer::Yes | Answer::Always), ..) | (None, _, Some(Decision::Allow)) => {
                ToolState::NotStarted
            }
            (None, true, _) => ToolState::AwaitingApproval,
            (None, false, Some(Decision::Ask)) => ToolState::NotPrompted,
            (None, false, Some(Decision::Deny)) => ToolState::Denied,
            (None, false, None) => ToolState::NotEvaluated,
        }
    }

    /// Whether the effect could not have reached outside the worktree, the
    /// session's temporary directory and the declared cache roots. What the
    /// record cannot establish counts as unconfined.
    #[must_use]
    pub fn is_confined(&self) -> bool {
        if self.is_read_candidate() {
            return false;
        }
        let Some(intent) = &self.intent else {
            return true;
        };
        match intent.tool.as_str() {
            tool if CONFINED_TOOLS.contains(&tool) => true,
            tool if COMMAND_TOOLS.contains(&tool) => {
                let sandbox = intent.sandbox;
                sandbox.applied != SandboxKind::None
                    && !sandbox.network
                    && sandbox.signals_scoped == Some(true)
            }
            _ => false,
        }
    }

    /// The intent of an edit or a write, which the engine's own tools
    /// perform on one file.
    #[must_use]
    pub fn file_change(&self) -> Option<&ToolIntent> {
        self.intent
            .as_ref()
            .filter(|intent| CONFINED_TOOLS.contains(&intent.tool.as_str()))
    }

    /// Whether the operation ran, or was about to run, a command.
    #[must_use]
    pub fn runs_command(&self) -> bool {
        self.process.is_some()
            || self
                .intent
                .as_ref()
                .is_some_and(|intent| COMMAND_TOOLS.contains(&intent.tool.as_str()))
    }

    /// The child session a `delegate` intent spawned.
    #[must_use]
    pub fn child(&self) -> Option<SessionId> {
        self.intent
            .as_ref()
            .and_then(|intent| intent.child.flatten())
    }

    /// Original read evidence controls recovery independently of this projection.
    pub(in crate::record) const fn is_read_candidate(&self) -> bool {
        self.read_state.is_some()
    }

    pub(super) const fn set_read_state(&mut self, state: OriginalReadState) {
        self.read_state = Some(state);
    }
}

/// One attempt of a model request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub reserved: RequestReserved,
    pub outcome: Option<RequestOutcome>,
}

/// An undo and, once it ended, how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoOperation {
    pub intent: UndoIntent,
    pub outcome: Option<UndoOutcome>,
}

/// A compaction attempt and whether it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactionOperation {
    pub started: CompactionStarted,
    /// `compaction` or `compaction_failed` exists.
    pub ended: bool,
}

/// A tool use in a model output that no `tool_call` record took up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UncalledToolUse {
    pub output: Seq,
    pub index: u32,
    pub id: String,
    pub name: String,
}

/// Every operation in a session, keyed by its op.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Operations {
    pub tools: BTreeMap<Op, ToolOperation>,
    /// Keyed by op, then by attempt.
    pub requests: BTreeMap<Op, BTreeMap<u32, Attempt>>,
    pub undos: BTreeMap<Op, UndoOperation>,
    pub compactions: BTreeMap<Op, CompactionOperation>,
    /// In record order, which is the order resume writes their calls.
    pub uncalled: Vec<UncalledToolUse>,
}

impl Operations {
    /// Applies `update` to the tool operation `op`, if a call opened one.
    fn with_tool(&mut self, op: Op, update: impl FnOnce(&mut ToolOperation)) {
        if let Some(tool) = self.tools.get_mut(&op) {
            update(tool);
        }
    }

    /// Takes in one record.
    pub(super) fn record(&mut self, body: &RecordBody) {
        match body {
            RecordBody::ToolCall(call) => {
                self.tools.insert(call.op, ToolOperation::new(call.clone()));
            }
            RecordBody::PermissionDecided(decided) => {
                self.with_tool(decided.op, |tool| tool.decision = Some(decided.clone()));
            }
            RecordBody::ApprovalRequested(requested) => self.with_tool(requested.op, |tool| {
                tool.prompted = Some(requested.intent_hash.clone());
            }),
            RecordBody::ApprovalAnswered(answered) => {
                self.with_tool(answered.op, |tool| tool.answer = Some(answered.answer));
            }
            RecordBody::ToolIntent(intent) => {
                self.with_tool(intent.op, |tool| tool.intent = Some(intent.clone()));
            }
            RecordBody::ProcessStarted(started) => {
                self.with_tool(started.op, |tool| tool.process = Some(started.clone()));
            }
            RecordBody::Reconciled(reconciled) => {
                self.with_tool(reconciled.op, |tool| tool.reconcile(reconciled));
            }
            RecordBody::ToolOutcome(outcome) => {
                self.with_tool(outcome.op, |tool| tool.outcome = Some(outcome.clone()));
            }
            RecordBody::RequestReserved(reserved) => {
                let attempt = Attempt {
                    reserved: reserved.clone(),
                    outcome: None,
                };
                let attempts = self.requests.entry(reserved.op).or_default();
                attempts.insert(reserved.attempt, attempt);
            }
            RecordBody::RequestOutcome(outcome) => {
                let attempt = self
                    .requests
                    .get_mut(&outcome.op)
                    .and_then(|attempts| attempts.get_mut(&outcome.attempt));
                if let Some(attempt) = attempt {
                    attempt.outcome = Some(outcome.clone());
                }
            }
            RecordBody::UndoIntent(intent) => {
                let undo = UndoOperation {
                    intent: intent.clone(),
                    outcome: None,
                };
                self.undos.insert(intent.op, undo);
            }
            RecordBody::UndoOutcome(outcome) => {
                if let Some(undo) = self.undos.get_mut(&outcome.op) {
                    undo.outcome = Some(outcome.clone());
                }
            }
            RecordBody::CompactionStarted(started) => {
                let compaction = CompactionOperation {
                    started: *started,
                    ended: false,
                };
                self.compactions.insert(started.op, compaction);
            }
            RecordBody::Compaction(compaction) => self.end_compaction(compaction.op),
            RecordBody::CompactionFailed(failed) => self.end_compaction(failed.op),
            // A model output's tool uses are taken in by `tool_uses`; the rest
            // open or advance no operation.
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
            | RecordBody::UserInput(_)
            | RecordBody::Command(_)
            | RecordBody::ModelOutput(_)
            | RecordBody::Checkpoint(_) => {}
        }
    }

    fn end_compaction(&mut self, op: Op) {
        if let Some(compaction) = self.compactions.get_mut(&op) {
            compaction.ended = true;
        }
    }

    /// Records the tool uses of a turn's output, before any of its calls.
    pub(super) fn tool_uses(&mut self, output: Seq, content: &[StoredBlock]) {
        for (index, block) in content.iter().enumerate() {
            if let StoredBlock::ToolUse { id, name, .. } = block {
                self.uncalled.push(UncalledToolUse {
                    output,
                    index: u32::try_from(index).unwrap_or(u32::MAX),
                    id: id.clone(),
                    name: name.clone(),
                });
            }
        }
    }

    /// Drops the tool uses a `tool_call` took up.
    pub(super) fn settle_uncalled(&mut self) {
        let called: BTreeSet<(Seq, u32)> = self
            .tools
            .values()
            .filter_map(|tool| match tool.call.origin {
                Origin::Model { output, index } => Some((output, index)),
                Origin::User | Origin::Engine(_) => None,
            })
            .collect();
        self.uncalled
            .retain(|tool_use| !called.contains(&(tool_use.output, tool_use.index)));
    }

    /// The number of the next attempt in a compaction `episode`.
    #[must_use]
    pub fn next_compaction_attempt(&self, episode: Seq) -> u32 {
        let attempts = self
            .compactions
            .values()
            .filter(|compaction| compaction.started.episode == episode)
            .count();
        u32::try_from(attempts).map_or(u32::MAX, |count| count.saturating_add(1))
    }
}
