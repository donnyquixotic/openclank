//! The state a session's records describe: the conversation a model is
//! sent, the input waiting for a turn, the calls not yet answered, and what
//! the session has spent. A live session and a resumed one fold the same
//! records, so a resumed model sees exactly what the live one did.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::iter;
use std::mem;
use std::ops::Range;

use super::{
    AgentReport, Applied, BackgroundCommandEnded, Binding, Compacted, CompactedInTurn, Goal,
    HookRan, HookResult, InputSource, ModelOutput, Op, PermissionMode, Record, RecordBody,
    RequestOutcome, RequestStatus, Seq, Spending, ToolStatus, Undone, Usage, UserInput,
};
use crate::provider::{ContentBlock, Message, MessageRole};

/// What the records describe.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conversation {
    /// What a model would be sent.
    pub messages: Vec<Message>,
    /// Each call's provider id, by its operation, for what a hook adds to
    /// its result.
    called: BTreeMap<Op, String>,
    /// The `user_input` records no turn has delivered, oldest first.
    pub queued: Vec<Seq>,
    /// The queued `!command` inputs that have not run, with their commands.
    pub commands: Vec<(Seq, String)>,
    /// The queued `!command` inputs that ran, which the next turn delivers.
    pub ran: Vec<Seq>,
    /// The queued `!command` inputs that started and have no result: the
    /// session ended while they ran.
    pub interrupted: Vec<Seq>,
    /// Whether a queued input is a message, which starts a turn.
    pub message_waiting: bool,
    /// Whether a background agent's report that starts a turn waits for
    /// one.
    pub report_waiting: bool,
    /// Whether any background agent's report waits for the next turn.
    pub reports_queued: bool,
    /// The last turn started; 0 before the first.
    pub turn: u32,
    /// A turn without its `turn_finished`.
    pub open_turn: Option<u32>,
    /// The model's tool uses without an outcome, in order.
    pub open_calls: Vec<OpenCall>,
    /// The mode the records set last.
    pub mode: Option<PermissionMode>,
    /// The session model the records name last.
    pub model: Option<Binding>,
    /// The cost of every attempt with an outcome.
    pub spent: Spending,
    /// The tokens the last completed request held, its output included:
    /// about what the next request starts from; 0 before the first and
    /// after a compaction.
    pub context: u64,
    /// Where each turn's messages start, for the turns `messages` still
    /// holds whole.
    starts: BTreeMap<u32, usize>,
    /// How many of `messages` the last completed request held, its reply
    /// included; 0 after a compaction.
    known: usize,
    /// The model's last reply that `messages` still holds: its operation
    /// and where it is.
    last_reply: Option<(Op, usize)>,
}

/// Where compacting inside a turn cuts the conversation.
#[derive(Debug)]
pub struct Cut<'a> {
    /// Where the summary ends and what is kept starts.
    pub at: CutAt,
    /// Every message before the cut, which the summary replaces.
    pub before: &'a [Message],
    /// The messages that started the latest turn, when they come before
    /// the cut; kept as they were.
    pub opening: &'a [Message],
    /// Every message from the cut on, kept as they were.
    pub latest: &'a [Message],
}

/// What a cut falls just before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutAt {
    /// The model's last reply, by its operation.
    Reply(Op),
    /// The message that started the latest turn, which has no reply yet.
    Turn(u32),
}

/// A tool use of the model's that has no outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenCall {
    /// The provider's call id.
    pub call_id: String,
    /// The tool it names.
    pub tool: String,
    /// The `tool_call` that opened the operation, once the engine took it.
    pub op: Option<Op>,
    /// Whether its intent was written, so it may have run.
    pub started: bool,
}

/// The session's spending passes the range of money, which no real session
/// reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the session's spending exceeds the range of money")]
pub struct SpendingOverflow;

impl Conversation {
    /// Folds `records`, in order, into the state they describe.
    ///
    /// # Errors
    ///
    /// Returns [`SpendingOverflow`] when the recorded spending passes the
    /// range of money.
    pub fn of(records: &[Record]) -> Result<Self, SpendingOverflow> {
        let mut state = Self::default();
        // The inputs no turn has delivered yet, and which carry a goal.
        let (mut inputs, goals) = (BTreeMap::new(), goal_conditions(records));
        let mut skills = BTreeMap::new();
        // Where each delivered input's message is, for the files attached
        // to it once its turn started.
        let mut delivered = BTreeMap::new();
        let (mut ran, mut started) = (BTreeMap::new(), Vec::new());
        let endpoints = request_endpoints(records);
        // What each `/undo` since the last turn started tells the next one.
        let mut undone = Vec::new();
        // The background agents' reports and commands' ends that arrived
        // while no turn ran, each with whether it starts a turn.
        let mut reports: Vec<(Vec<ContentBlock>, bool)> = Vec::new();
        for record in records {
            match &record.body {
                RecordBody::Header(header) => state.model = Some(header.model.clone()),
                RecordBody::Model(set) => state.model = Some(set.model.clone()),
                RecordBody::Mode(set) => state.mode = Some(set.mode),
                RecordBody::UserInput(input) => {
                    inputs.insert(record.seq, input);
                }
                RecordBody::CommandStarted(command) => started.push(command.input),
                RecordBody::CommandRan(command) => {
                    ran.insert(command.input, command.text.as_str());
                }
                RecordBody::FileAttached(attached) => {
                    let text = attached.text.clone();
                    state.attach(&delivered, attached.input, ContentBlock::Text { text });
                }
                RecordBody::ImageAttached(attached) => {
                    let (kind, data) = (attached.kind, attached.data.clone());
                    state.attach(
                        &delivered,
                        attached.input,
                        ContentBlock::Image { kind, data },
                    );
                }
                RecordBody::SkillLoaded(loaded) => {
                    skills.insert(loaded.input, loaded.text.as_str());
                }
                RecordBody::InputReturned(returned) => {
                    for seq in &returned.inputs {
                        inputs.remove(seq);
                    }
                }
                RecordBody::TurnStarted(started) => {
                    state.starts.insert(started.turn, state.messages.len());
                    let waiting = (&mut inputs, &mut skills, &ran, &goals);
                    state.deliver(&started.inputs, waiting, &mut delivered);
                    state.push(MessageRole::User, mem::take(&mut undone));
                    for (report, _) in reports.drain(..) {
                        state.push(MessageRole::User, report);
                    }
                    state.turn = state.turn.max(started.turn);
                    state.open_turn = Some(started.turn);
                }
                RecordBody::InputDelivered(given) => {
                    let waiting = (&mut inputs, &mut skills, &ran, &goals);
                    state.deliver(&given.inputs, waiting, &mut delivered);
                }
                RecordBody::TurnFinished(_) => state.open_turn = None,
                RecordBody::RequestOutcome(outcome) => state.request_outcome(outcome)?,
                RecordBody::Compacted(compacted) => {
                    // The inputs attached to are all in the summary or
                    // already folded; none is attached to again.
                    delivered.clear();
                    state.compact(compacted);
                }
                RecordBody::CompactedInTurn(compacted) => {
                    delivered.clear();
                    state.compact_in_turn(compacted);
                }
                RecordBody::ModelOutput(output) => state.model_output(output, &endpoints),
                RecordBody::ToolCall(call) => state.called(call.op, &call.call_id),
                RecordBody::HookRan(ran) => state.add_to_result(ran),
                RecordBody::ToolIntent(intent) => {
                    if let Some(open) = state.open_at(intent.op) {
                        open.started = true;
                    }
                }
                RecordBody::ToolOutcome(outcome) => {
                    state.answer(outcome.op, &outcome.result, outcome.status);
                }
                RecordBody::Undone(done) => undone.push(text_block(undo_note(done))),
                RecordBody::Applied(applied) => undone.push(text_block(applied_note(applied))),
                RecordBody::AgentReport(report) => state.report(reported(report), &mut reports),
                RecordBody::BackgroundCommandEnded(end) => state.report(ended(end), &mut reports),
                RecordBody::Repair(_)
                | RecordBody::FileBefore(_)
                | RecordBody::TurnFiles(_)
                | RecordBody::Delegated(_)
                | RecordBody::Discarded(_)
                | RecordBody::ApplyFailed(_)
                | RecordBody::ApplyStarted(_)
                | RecordBody::ChildOf(_)
                | RecordBody::RequestStarted(_)
                | RecordBody::Resumed
                | RecordBody::Shutdown(_)
                | RecordBody::Error(_)
                | RecordBody::ApprovalRequested(_)
                | RecordBody::ApprovalAnswered(_)
                | RecordBody::Goal(_) => {}
            }
        }
        state.waiting(&inputs, &ran, &started, &reports);
        state.queued = inputs.into_keys().collect();
        state.after_fork(records).map(|()| state)
    }

    /// Sorts what waits for the next turn: the `inputs` no turn delivered,
    /// as `ran` and `started` say of the commands among them, and the
    /// background agents' reports and commands' ends, `reports`.
    fn waiting(
        &mut self,
        inputs: &BTreeMap<Seq, &UserInput>,
        ran: &BTreeMap<Seq, &str>,
        started: &[Seq],
        reports: &[(Vec<ContentBlock>, bool)],
    ) {
        for (&seq, input) in inputs {
            match input.command() {
                Some(_) if ran.contains_key(&seq) => self.ran.push(seq),
                Some(_) if started.contains(&seq) => self.interrupted.push(seq),
                Some(command) => self.commands.push((seq, command.to_owned())),
                None => self.message_waiting = true,
            }
        }
        self.report_waiting = reports.iter().any(|&(_, wakes)| wakes);
        self.reports_queued = !reports.is_empty();
    }

    /// Sends the model each of `seqs` still waiting, as `waiting` holds
    /// them with their skills and commands' results, noting in `delivered`
    /// where each went for the files attached to it.
    fn deliver(
        &mut self,
        seqs: &[Seq],
        (inputs, skills, ran, goals): Waiting<'_, '_>,
        delivered: &mut BTreeMap<Seq, usize>,
    ) {
        for seq in seqs {
            if let Some(input) = inputs.remove(seq) {
                let skill = skills.remove(seq);
                let content =
                    input_content(input, ran.get(seq).copied(), skill, goals.contains(seq));
                self.push(MessageRole::User, content);
                delivered.insert(*seq, self.messages.len() - 1);
            }
        }
    }

    /// A background agent's report or a command's end, `report`, with
    /// whether it wakes: to the model at once inside a turn, and otherwise
    /// with the next turn, which it starts when it wakes.
    fn report(
        &mut self,
        report: (Vec<ContentBlock>, bool),
        waiting: &mut Vec<(Vec<ContentBlock>, bool)>,
    ) {
        if self.open_turn.is_some() {
            self.push(MessageRole::User, report.0);
        } else {
            waiting.push(report);
        }
    }

    fn push(&mut self, role: MessageRole, content: Vec<ContentBlock>) {
        if !content.is_empty() {
            self.messages.push(Message { role, content });
        }
    }

    /// The model's reply, its provider state marked as that of the
    /// endpoint `endpoints` says its request went to.
    fn model_output(&mut self, output: &ModelOutput, endpoints: &BTreeMap<Op, &str>) {
        let mut content = output.content.clone();
        for block in &mut content {
            match block {
                ContentBlock::ToolUse { id, name, .. } => self.open_calls.push(OpenCall {
                    call_id: id.clone(),
                    tool: name.clone(),
                    op: None,
                    started: false,
                }),
                ContentBlock::Opaque { endpoint, .. } => {
                    *endpoint = endpoints.get(&output.op).map(|&from| from.to_owned());
                }
                _ => {}
            }
        }
        if !content.is_empty() {
            self.last_reply = Some((output.op, self.messages.len()));
        }
        self.push(MessageRole::Assistant, content);
    }

    /// The messages before `turn`, which a compaction keeping `turn` and
    /// the turns after it would summarize; `None` when `turn` is not held
    /// whole or nothing comes before it.
    #[must_use]
    pub fn before_turn(&self, turn: u32) -> Option<&[Message]> {
        let at = *self.starts.get(&turn)?;
        (at > 0).then(|| &self.messages[..at])
    }

    /// The messages of `turn` and the turns after it, as far as `messages`
    /// holds them.
    #[must_use]
    pub fn turns_from(&self, turn: u32) -> &[Message] {
        let at = self
            .starts
            .range(turn..)
            .next()
            .map_or(self.messages.len(), |(_, &at)| at);
        &self.messages[at..]
    }

    /// Where compacting inside a turn would cut: before the model's last
    /// reply, or before the message that started the latest turn when no
    /// reply has come since. `None` when nothing but that turn's opening
    /// comes before the cut.
    #[must_use]
    pub fn cut(&self) -> Option<Cut<'_>> {
        let start = self.starts.get(&self.turn).copied();
        match self.last_reply {
            Some((reply, at)) if start.is_none_or(|start| start <= at) => {
                let opening = self.opening(at);
                (at > opening.len()).then(|| Cut {
                    at: CutAt::Reply(reply),
                    before: &self.messages[..at],
                    opening: &self.messages[opening],
                    latest: &self.messages[at..],
                })
            }
            _ => {
                let start = start.filter(|&start| start > 0)?;
                Some(Cut {
                    at: CutAt::Turn(self.turn),
                    before: &self.messages[..start],
                    opening: &[],
                    latest: &self.messages[start..],
                })
            }
        }
    }

    /// Where the messages that started the latest turn are, running or
    /// finished, when they come before `reply`: from the turn's start to
    /// its first reply.
    fn opening(&self, reply: usize) -> Range<usize> {
        let Some(start) = self
            .starts
            .get(&self.turn)
            .copied()
            .filter(|&start| start <= reply)
        else {
            return 0..0;
        };
        let end = self.messages[start..reply]
            .iter()
            .position(|message| message.role == MessageRole::Assistant)
            .map_or(reply, |at| start + at);
        start..end
    }

    /// The messages the conversation took in after the last completed
    /// request, which [`Conversation::context`] doesn't count; all of them
    /// before the first and after a compaction.
    #[must_use]
    pub fn gained(&self) -> &[Message] {
        &self.messages[self.known..]
    }

    /// Adds `block` to the message `input` became, once `delivered` says
    /// where that is; before then nothing attaches.
    fn attach(&mut self, delivered: &BTreeMap<Seq, usize>, input: Seq, block: ContentBlock) {
        if let Some(message) = delivered
            .get(&input)
            .and_then(|&at| self.messages.get_mut(at))
        {
            message.content.push(block);
        }
    }

    /// Replaces the messages before `compacted.kept_from` with its summary;
    /// between turns, the next turn keeps nothing before it.
    fn compact(&mut self, compacted: &Compacted) {
        let at = match self.starts.get(&compacted.kept_from) {
            Some(&at) => at,
            None if self.open_turn.is_none() && compacted.kept_from == self.turn + 1 => {
                self.messages.len()
            }
            None => return,
        };
        let kept = self.messages.split_off(at);
        let text = format!(
            "Turns 1 to {} of this conversation were compacted into this summary:\n\n{}",
            compacted.kept_from - 1,
            compacted.summary
        );
        self.messages = vec![Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text { text }],
        }];
        self.messages.extend(kept);
        self.starts = self
            .starts
            .iter()
            .filter(|&(&turn, _)| turn >= compacted.kept_from)
            .map(|(&turn, &start)| (turn, start - at + 1))
            .collect();
        self.last_reply = self
            .last_reply
            .filter(|&(_, reply)| reply >= at)
            .map(|(op, reply)| (op, reply - at + 1));
        self.context = 0;
        self.known = 0;
    }

    /// Replaces everything before the reply `compacted.kept_reply` with its
    /// summary, then the messages that started the latest turn, kept as
    /// they were; nothing changes unless that reply is the last.
    fn compact_in_turn(&mut self, compacted: &CompactedInTurn) {
        let Some((op, at)) = self
            .last_reply
            .filter(|&(op, _)| op == compacted.kept_reply)
        else {
            return;
        };
        let opening = self.opening(at);
        let latest = self.messages.split_off(at);
        let opening: Vec<Message> = self.messages.drain(opening).collect();
        let text = format!(
            "The conversation before your latest reply, this turn's earlier steps included, was compacted into this summary:\n\n{}",
            compacted.summary
        );
        let reply = 1 + opening.len();
        self.messages = iter::once(Message {
            role: MessageRole::User,
            content: vec![ContentBlock::Text { text }],
        })
        .chain(opening)
        .chain(latest)
        .collect();
        self.starts = self
            .starts
            .iter()
            .filter_map(|(&turn, &start)| {
                if start >= at {
                    Some((turn, start - at + reply))
                } else {
                    // The latest turn's opening now follows the summary.
                    (turn == self.turn).then_some((turn, 1))
                }
            })
            .collect();
        self.last_reply = Some((op, reply));
        self.context = 0;
        self.known = 0;
    }

    /// For a fork, counts only what was spent after its point, and tells
    /// the model of the fork with the first turn after it.
    fn after_fork(&mut self, records: &[Record]) -> Result<(), SpendingOverflow> {
        let after = since_fork(records);
        if after.len() == records.len() {
            return Ok(());
        }
        self.spent = Spending::default();
        for record in after {
            if let RecordBody::RequestOutcome(outcome) = &record.body {
                self.spent = self
                    .spent
                    .checked_add(outcome.cost_usd)
                    .ok_or(SpendingOverflow)?;
            }
        }
        let first = after.iter().find_map(|record| match &record.body {
            RecordBody::TurnStarted(started) => self.starts.get(&started.turn),
            _ => None,
        });
        if let Some(message) = first.and_then(|&at| self.messages.get_mut(at)) {
            message.content.insert(0, text_block(FORKED.to_owned()));
        }
        Ok(())
    }

    /// Adds an attempt's cost, and for a completed one takes its tokens as
    /// the context.
    fn request_outcome(&mut self, outcome: &RequestOutcome) -> Result<(), SpendingOverflow> {
        self.spent = self
            .spent
            .checked_add(outcome.cost_usd)
            .ok_or(SpendingOverflow)?;
        if outcome.status == RequestStatus::Completed {
            let Usage {
                input,
                output,
                cache_read,
                cache_write,
            } = outcome.usage;
            self.context = [input, output, cache_read, cache_write]
                .into_iter()
                .fold(0, u64::saturating_add);
            self.known = self.messages.len();
        }
        Ok(())
    }

    fn open_with_id(&mut self, call_id: &str) -> Option<&mut OpenCall> {
        self.open_calls
            .iter_mut()
            .find(|open| open.op.is_none() && open.call_id == call_id)
    }

    fn open_at(&mut self, op: Op) -> Option<&mut OpenCall> {
        self.open_calls.iter_mut().find(|open| open.op == Some(op))
    }

    /// Notes that the call `id` became the operation `op`.
    fn called(&mut self, op: Op, id: &str) {
        self.called.insert(op, id.to_owned());
        if let Some(open) = self.open_with_id(id) {
            open.op = Some(op);
        }
    }

    /// Adds what the hook run `ran` added to its call's result.
    fn add_to_result(&mut self, ran: &HookRan) {
        let (Some(op), HookResult::Added { text }) = (ran.op, &ran.result) else {
            return;
        };
        let Some(id) = self.called.get(&op) else {
            return;
        };
        let block = self
            .messages
            .iter_mut()
            .rev()
            .flat_map(|message| message.content.iter_mut())
            .find_map(|block| match block {
                ContentBlock::ToolResult {
                    tool_use_id, text, ..
                } if tool_use_id == id => Some(text),
                _ => None,
            });
        if let Some(result) = block {
            result.push_str("\n\n");
            result.push_str(text);
        }
    }

    /// Answers the open call `op` with its result.
    fn answer(&mut self, op: Op, result: &str, status: ToolStatus) {
        let Some(at) = self.open_calls.iter().position(|open| open.op == Some(op)) else {
            return;
        };
        let call = self.open_calls.remove(at);
        self.push(
            MessageRole::Tool,
            vec![ContentBlock::ToolResult {
                tool_use_id: call.call_id,
                text: result.to_owned(),
                is_error: status != ToolStatus::Ok,
            }],
        );
    }
}

/// The inputs that carry a goal's condition: each is the record right
/// after its goal was set.
fn goal_conditions(records: &[Record]) -> BTreeSet<Seq> {
    records
        .windows(2)
        .filter_map(|pair| match (&pair[0].body, &pair[1].body) {
            (RecordBody::Goal(Goal::Set { .. }), RecordBody::UserInput(_)) => Some(pair[1].seq),
            _ => None,
        })
        .collect()
}

/// The endpoint each request went to, by its operation, for the provider
/// state in its reply.
fn request_endpoints(records: &[Record]) -> BTreeMap<Op, &str> {
    records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::RequestStarted(started) => Some((started.op, started.endpoint.as_str())),
            _ => None,
        })
        .collect()
}

/// The inputs no turn has delivered yet, the skill text each invoked,
/// each `!command`'s result, and the inputs that carry a goal's condition.
type Waiting<'m, 'a> = (
    &'m mut BTreeMap<Seq, &'a UserInput>,
    &'m mut BTreeMap<Seq, &'a str>,
    &'m BTreeMap<Seq, &'a str>,
    &'m BTreeSet<Seq>,
);

/// What a delivered input sends the model: its text, said as a `goal`'s
/// condition, a judge's reason or a hook's where it is one, or for a
/// `!command` that ran, the command and `result`; then any skill text it
/// invoked.
fn input_content(
    input: &UserInput,
    result: Option<&str>,
    skill: Option<&str>,
    goal: bool,
) -> Vec<ContentBlock> {
    let text = match (input.command(), result) {
        (Some(command), Some(result)) => {
            format!("The user typed `!{command}` to run it themselves. {result}")
        }
        _ if goal => format!(
            "The user set a goal. Work until this condition holds: {}",
            input.text
        ),
        _ => match input.source {
            InputSource::Goal => format!(
                "The goal isn't met yet, by a check of the conversation: {}",
                input.text
            ),
            InputSource::Hook => format!(
                "One of the user's Stop hooks sent the turn back. Its reason: {}",
                input.text
            ),
            InputSource::Tui
            | InputSource::Stdin
            | InputSource::ExecArg
            | InputSource::Delegate => input.text.clone(),
        },
    };
    iter::once(text)
        .chain(skill.map(str::to_owned))
        .map(|text| ContentBlock::Text { text })
        .collect()
}

/// What the model is told of an undo, with the next input.
fn undo_note(undone: &Undone) -> String {
    let mut note = format!(
        "The user ran /undo, which put back the files turn {} changed to what they held before it.",
        undone.turn
    );
    for (what, paths) in [
        ("Restored", &undone.restored),
        ("Deleted", &undone.deleted),
        ("Left as they are", &undone.skipped),
        ("Not changed yet", &undone.failed),
    ] {
        if !paths.is_empty() {
            // Writing to a `String` cannot fail.
            write!(note, " {what}: {}.", paths.join(", ")).ok();
        }
    }
    note.push_str(" These files may differ from what you last read.");
    note
}

/// What the model is told of a background agent's report, whose words they
/// are, then the report, with whether it starts a turn.
fn reported(report: &AgentReport) -> (Vec<ContentBlock>, bool) {
    let text = format!(
        "The background agent {} reports; this is its own message, not the user's:\n\n{}",
        report.label, report.text
    );
    (vec![text_block(text)], report.ending.wakes())
}

/// What the model is told of a background command's `end`, with whether
/// it starts a turn.
fn ended(end: &BackgroundCommandEnded) -> (Vec<ContentBlock>, bool) {
    (vec![text_block(end.text.clone())], end.ending.wakes())
}

/// What the model is told of an apply of a writer's work.
fn applied_note(applied: &Applied) -> String {
    let files: Vec<&str> = applied.files.iter().map(String::as_str).collect();
    format!(
        "The user applied {}'s changes to their folder, as uncommitted changes: {}. These files may differ from what you last read.",
        applied.label,
        files.join(", ")
    )
}

/// What the model is told with the first turn after a fork.
const FORKED: &str = "This conversation was forked from an earlier one at this point, so files may have changed since: check them before relying on what was said. The earlier agents and background commands aren't available here.";

/// The records from the first one after a fork's point, or all of them in
/// a session that is no fork: what its cost, `/undo`, agents and checkouts
/// come from. Its agents' records, numbered from 1, may follow.
#[must_use]
pub fn since_fork(records: &[Record]) -> &[Record] {
    let at = match records.first().map(|record| &record.body) {
        Some(RecordBody::Header(header)) => header.forked.map(|forked| forked.at),
        _ => None,
    };
    at.map_or(records, |at| {
        let first = records.iter().position(|record| record.seq > at);
        &records[first.unwrap_or(records.len())..]
    })
}

const fn text_block(text: String) -> ContentBlock {
    ContentBlock::Text { text }
}
