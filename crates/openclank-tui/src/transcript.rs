//! The transcript: what the session's events say, as rows. Finished rows go
//! to the terminal's scrollback once and never change; the reply still
//! streaming, and input and notes queued behind it, stay live until their
//! turn ends.
//!
//! A streaming reply is cut where a block ends: after a blank line, outside
//! a fenced code block, before a line that starts in its first column. Each
//! piece is rendered on its own, so the rows a reply ends with depend only on
//! its text, never on how the text was split into deltas.

use std::collections::BTreeMap;
use std::time::Duration;
use std::{iter, mem};

use openclank_core::frontend::{
    Activity, Event, EventKind, View, command_output, hook_line, recorded_display,
};
use openclank_core::provider::ContentBlock;
use openclank_core::record::{
    CommandRan, ErrorClass, Exit, Goal, GoalStop, HookRan, HookResult, InputSource, InputState, Op,
    PermissionMode, Record, RecordBody, Refusal, RequestOutcome, TurnEnd, TurnFinished, Undone,
    UserInput, Verdict,
};
use openclank_core::tools::TodoArgs;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use crate::command;
use crate::mark::{self, Mark};
use crate::markdown;
use crate::row::{self, Row};
use crate::status::{self, Price};
use crate::theme::{self, Role};

/// The hint under a request the endpoint refused or kept limiting.
const SWITCH_MODEL: &str = "/model switches to another model.";

/// What one record leaves to the one after it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    /// [`SWITCH_MODEL`] is owed under the failure, unless the turn moves to
    /// the fallback model.
    Hint,
    /// The turn moved to the fallback model, whose line already says the
    /// switch recorded next, if the session moved with it.
    Switch,
}

/// Whether collapsed units are shown whole: as Ctrl+O sets, and while a
/// search is open, whatever Ctrl+O set.
#[derive(Clone, Copy, Default)]
struct Expanded {
    by_key: bool,
    searched: bool,
}

/// The transcript of one session, fed its events in order.
#[derive(Default)]
pub(crate) struct Transcript {
    /// Units finished, oldest first: each entry, or each piece of a reply,
    /// with the blank row before it. All are kept, so the scrollback can be
    /// written again at a new width.
    finished: Vec<Vec<Row>>,
    /// How many of `finished` the scrollback has been given.
    given: usize,
    /// The whole rows of each unit `finished` holds collapsed, by its index
    /// there.
    whole: BTreeMap<usize, Vec<Row>>,
    expanded: Expanded,
    /// What the next entry comes after, with units collapsed.
    above: Above,
    /// What it comes after, with units whole.
    above_whole: Above,
    reply: Option<Reply>,
    /// The replies held back, each in pieces, until the turn goes on or
    /// ends.
    settling: Vec<Vec<Vec<Row>>>,
    /// How many replies were folded since a closing line last counted them.
    folded: usize,
    /// Input that arrived while a turn ran, and notes made then, shown live
    /// until the turn takes the input or ends.
    queued: Vec<Held>,
    running: bool,
    /// The tool calls under way, as the view shows them.
    activity: Activity,
    /// The reasoning summary streaming, which the verbose view shows until
    /// anything else is finished.
    reasoning: Option<Reasoning>,
    /// The `delegate` calls running, shown live with their agents'
    /// progress.
    delegations: BTreeMap<Op, changes::Delegation>,
    /// The model's todo list, as the latest `todo` call the tool accepted
    /// set it; `None` for an empty one.
    todo: Option<TodoArgs>,
    turn: Turn,
    /// Whether a background agent is at work, as the session says.
    agents_working: bool,
    /// What the session's model costs: on this computer, a turn's line
    /// shows its tokens rather than a cost, as the status line does.
    price: Price,
    /// The request failure shown last, so a retry that fails the same way
    /// isn't shown again.
    failed: Option<(Op, String)>,
    /// What the last record leaves to the next one.
    pending: Option<Pending>,
    /// The call of this session whose display is the last unit finished,
    /// so its result, coming next, hangs under it.
    parent: Option<Op>,
    /// How many units were finished once a request's failure was, so what
    /// else is said of it, coming next, hangs under it.
    failure: Option<usize>,
}

/// What an entry comes after, which decides the blank row before it.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Above {
    /// Nothing, or your painted message, whose own rows set it apart.
    #[default]
    Edge,
    /// A line that touches another in the minimal view.
    Line,
    Entry,
}

impl Above {
    /// Whether a blank row comes between this and `entry`.
    fn sets_off(self, entry: Self) -> bool {
        self != Self::Edge && (self, entry) != (Self::Line, Self::Line)
    }
}

/// The turn running, as its records say.
#[derive(Default)]
struct Turn {
    /// When it started, in milliseconds since 1970.
    began: Option<u64>,
    /// How many files it changed with `edit` or `write`.
    files: usize,
    /// Whether it only took in agents' reports and called no tool, so it
    /// ends without its line while another agent is at work.
    reports_only: bool,
    /// Whether its last call started an agent, so its reply says no more
    /// than that.
    delegated: bool,
    /// Whether it runs in read mode, where its reply can be a plan you're
    /// asked to accept.
    read_mode: bool,
}

/// The reasoning summary of one attempt, as it streams.
struct Reasoning {
    op: Op,
    attempt: u32,
    text: String,
}

/// The text of one attempt's reply, and how much of it is finished.
struct Reply {
    op: Op,
    attempt: u32,
    source: String,
    /// The byte offset in `source` up to which rows are finished.
    finished: usize,
    cuts: Cuts,
    /// Whether it isn't drawn while it's written, as the minimal view may
    /// fold it.
    held: bool,
}

impl Reply {
    /// The rows of the next piece whose end has streamed, if any.
    fn next_piece(&mut self) -> Option<Vec<Row>> {
        let cut = self.cuts.next(&self.source)?;
        let rows = markdown::render(&self.source[self.finished..cut]);
        self.finished = cut;
        Some(rows)
    }

    /// The rows after the last finished piece.
    fn tail(&self) -> Vec<Row> {
        markdown::render(&self.source[self.finished..])
    }
}

impl Transcript {
    /// Says what the session's model costs, which a turn's line follows.
    pub(crate) const fn set_price(&mut self, price: Price) {
        self.price = price;
    }

    /// Says whether a background agent is at work.
    pub(crate) const fn set_agents_working(&mut self, working: bool) {
        self.agents_working = working;
    }

    /// The transcript as `view` shows it.
    pub(crate) fn new(view: View) -> Self {
        Self {
            activity: Activity::new(view),
            ..Self::default()
        }
    }

    /// Shows as much as `view` does from now on.
    pub(crate) const fn set_view(&mut self, view: View) {
        self.activity.set_view(view);
    }

    /// An empty transcript showing as much as this one does, long output
    /// whole while a search shows this one's so.
    pub(crate) fn alike(&self) -> Self {
        let mut alike = Self::new(self.activity.view());
        alike.expanded.searched = self.expanded.searched;
        alike
    }

    /// The model's todo list, once a `todo` call has set one.
    pub(crate) const fn todo(&self) -> Option<&TodoArgs> {
        self.todo.as_ref()
    }

    /// Every unit, finished and still changing, oldest first.
    pub(crate) fn units(&self) -> Vec<Vec<Row>> {
        (0..self.finished.len())
            .map(|unit| self.unit(unit).to_vec())
            .chain(self.live())
            .collect()
    }

    /// Shows collapsed units whole, or collapsed again.
    pub(crate) const fn toggle_expanded(&mut self) {
        self.expanded.by_key = !self.expanded.by_key;
    }

    /// Shows collapsed units whole while `searched`, and as Ctrl+O set
    /// once not; a search Enter closed keeps them whole.
    pub(crate) const fn set_searched(&mut self, searched: bool, kept: bool) {
        self.expanded.searched = searched;
        self.expanded.by_key |= kept;
    }

    /// Whether collapsed units are shown whole.
    pub(crate) const fn expanded(&self) -> bool {
        self.expanded.by_key || self.expanded.searched
    }

    /// Whether the view is the minimal one.
    fn minimal(&self) -> bool {
        self.activity.view() == View::Minimal
    }

    /// Whether the minimal view folds the turn's reply if the turn ends
    /// now: agents are still at work, so it settles nothing.
    fn folds_reply(&self) -> bool {
        self.minimal()
            && self.agents_working
            && (self.turn.reports_only || self.turn.delegated)
            && !self.turn.read_mode
    }

    /// The finished unit at `index`, as shown now.
    fn unit(&self, index: usize) -> &[Row] {
        match self.whole.get(&index) {
            Some(whole) if self.expanded() => whole,
            _ => &self.finished[index],
        }
    }

    /// Takes in one event.
    pub(crate) fn apply(&mut self, event: &Event) {
        match &event.kind {
            EventKind::TextDelta { op, attempt, text } => self.stream(*op, *attempt, text),
            EventKind::Record(appended) => self.record(&appended.record),
            EventKind::Change { op, display } => self.change(*op, display),
            EventKind::UndoAsks { text, .. } => self.notice(&text.lines().collect::<Vec<_>>()),
            EventKind::Found(notes) => self.notice(notes),
            EventKind::ReasoningDelta { op, attempt, text } => {
                self.reason(*op, *attempt, text);
            }
            // A background command's output shows in its own view, and
            // `/permissions`' panel and changes read in their lists.
            EventKind::Meter(_)
            | EventKind::Permissions(_)
            | EventKind::Changes { .. }
            | EventKind::Forked { .. }
            | EventKind::Context(_)
            | EventKind::CommandOutput { .. }
            | EventKind::Retrying(_)
            | EventKind::AutoRuns(_) => {}
        }
    }

    /// The units finished since the last call, for the scrollback.
    pub(crate) fn take_finished(
        &mut self,
    ) -> impl DoubleEndedIterator<Item = &[Row]> + ExactSizeIterator {
        let given = mem::replace(&mut self.given, self.finished.len());
        let this = &*self;
        (given..this.finished.len()).map(|unit| this.unit(unit))
    }

    /// Every unit finished, for the scrollback written again; those not yet
    /// taken are taken.
    pub(crate) fn take_all_finished(
        &mut self,
    ) -> impl DoubleEndedIterator<Item = &[Row]> + ExactSizeIterator {
        self.given = self.finished.len();
        let this = &*self;
        (0..this.finished.len()).map(|unit| this.unit(unit))
    }

    /// The units finished after the first `from`, for a fullscreen view,
    /// which keeps those it has.
    pub(crate) fn finished_after(&self, from: usize) -> impl Iterator<Item = &[Row]> {
        (from..self.finished.len()).map(|unit| self.unit(unit))
    }

    /// The units still changing: the unfinished end of the reply, unless
    /// it's held back, then the input queued behind it, each with the blank
    /// row before it.
    #[must_use]
    pub(crate) fn live(&self) -> Vec<Vec<Row>> {
        let mut units = Vec::new();
        let mut above = if self.expanded() {
            self.above_whole
        } else {
            self.above
        };
        let reasoning = self
            .reasoning
            .as_ref()
            .map(|reasoning| reasoning_rows(&reasoning.text))
            .unwrap_or_default();
        let tail = self
            .reply
            .as_ref()
            .filter(|reply| !reply.held)
            .map(Reply::tail)
            .unwrap_or_default();
        let delegations: Vec<Vec<Row>> = self
            .delegations
            .values()
            .map(|delegation| delegation.rows(self.activity.view()))
            .collect();
        for entry in iter::once(&reasoning)
            .chain(iter::once(&tail))
            .chain(&delegations)
            .chain(self.queued.iter().map(Held::rows))
        {
            if entry.is_empty() {
                continue;
            }
            let kind = self.kind(entry);
            let mut unit = Vec::with_capacity(entry.len() + 1);
            if above.sets_off(kind) {
                unit.push(Row::default());
            }
            unit.extend(entry.iter().cloned());
            units.push(unit);
            above = kind;
        }
        units
    }

    /// Takes in one record of a resumed session's history, whose replies
    /// were never streamed: a reply is shown from its recorded text, and a
    /// call from what you were asked or else its recorded arguments.
    pub(crate) fn history(&mut self, record: &Record) {
        if let RecordBody::ModelOutput(output) = &record.body {
            for block in &output.content {
                match block {
                    ContentBlock::Text { text } => self.stream(output.op, output.attempt, text),
                    ContentBlock::ReasoningSummary { text } => {
                        self.reason(output.op, output.attempt, text);
                    }
                    _ => {}
                }
            }
        }
        self.record(record);
        match &record.body {
            RecordBody::ApprovalRequested(requested) => {
                self.approval(requested.op, &requested.display);
            }
            RecordBody::ToolIntent(intent) => {
                if let Some(display) = recorded_display(intent) {
                    self.change(intent.op, &display);
                }
            }
            _ => {}
        }
    }

    /// Shows your message, or holds it while it's queued; a goal's next
    /// turn starts with the judge's reason, which shows only on its
    /// verdict's line.
    fn user_input(&mut self, input: &UserInput) {
        // A goal's or a hook's reason shows on its own line already.
        if matches!(input.source, InputSource::Goal | InputSource::Hook) {
            return;
        }
        // `/plan`'s and `/init`'s prompts show as you typed them.
        let text = command::as_typed(&input.text);
        match input.state {
            InputState::Immediate => {
                self.end_reply();
                self.finish_message(&text);
            }
            InputState::Queued => self.queued.push(Held::Input {
                waiting: waiting_rows(&text),
                text: text.into_owned(),
            }),
        }
    }

    /// Shows a hook's run: in the normal view only when it refused, failed,
    /// or sent the model back or ended the turn; in verbose, every run.
    fn hook(&mut self, ran: &HookRan) {
        let Some(said) = hook_line(ran, self.activity.view()) else {
            return;
        };
        let mark = match ran.result {
            HookResult::Refused { .. } => Mark::NeedsYou,
            HookResult::Failed { .. } => Mark::Failed,
            HookResult::Ended => Mark::Stopped,
            HookResult::Continued { .. } | HookResult::Added { .. } | HookResult::Nothing => {
                Mark::Step
            }
        };
        let mut row = Row::new(mark.lead(), vec![]);
        row.push(&said, Style::new());
        self.show(vec![row.touching()]);
    }

    /// Shows the line a goal's record says, if any.
    fn goal(&mut self, goal: &Goal) {
        if let Some((mark, said)) = goal_line(goal) {
            let mut row = Row::new(mark.lead(), vec![]);
            row.push(&said, Style::new());
            self.show(vec![row.touching()]);
        }
    }

    /// Shows how an attempt ended: a failure once however many attempts fail
    /// alike, and in the verbose view the tokens it took.
    fn request_outcome(&mut self, outcome: &RequestOutcome) {
        self.end_reply_of(outcome.op, outcome.attempt);
        if let Some(error) = &outcome.error {
            let failed = Some((outcome.op, error.message.clone()));
            if self.failed != failed {
                self.finish(vec![error_row(&error.message)]);
                self.failure = Some(self.finished.len());
                self.failed = failed;
            }
            // Only a request's last attempt carries either class.
            self.pending = matches!(error.class, ErrorClass::Refused | ErrorClass::Limited)
                .then_some(Pending::Hint);
        } else {
            self.failure = None;
        }
        // A request's tokens are a note, not a step.
        if self.activity.view() == View::Verbose {
            self.end_reply();
            self.finish_failure(note_row(&status::request(outcome)));
        }
    }

    /// Takes in one record.
    fn record(&mut self, record: &Record) {
        let body = &record.body;
        let fallback = matches!(body, RecordBody::Error(error) if error.is(Refusal::Fallback));
        let pending = self.pending.take();
        if pending == Some(Pending::Hint) && !fallback {
            self.finish_failure(note_row(SWITCH_MODEL));
        }
        match body {
            RecordBody::UserInput(input) => self.user_input(input),
            RecordBody::ModelOutput(output) => {
                self.end_reply_of(output.op, output.attempt);
            }
            RecordBody::RequestOutcome(outcome) => self.request_outcome(outcome),
            // Under the failure, at once, as the turn goes on.
            RecordBody::Error(error) if fallback => {
                self.finish_failure(note_row(&error.message));
                self.pending = Some(Pending::Switch);
            }
            // An engine error names a command it refused, or a step that
            // ends the turn; either way the reply is left whole.
            RecordBody::Error(error) => {
                let rows = vec![error_row(&error.message)];
                self.show(rows);
            }
            RecordBody::Goal(goal) => self.goal(goal),
            RecordBody::HookRan(ran) => self.hook(ran),
            RecordBody::Model(_) if pending == Some(Pending::Switch) => {}
            RecordBody::Model(set) => {
                self.notice(&[format!("switched to {}, from the next turn", set.model)]);
            }
            // Taken back while a turn runs; otherwise given back on resume.
            RecordBody::InputReturned(_) => {
                self.queued.retain(|held| matches!(held, Held::Note(_)));
                if !self.running {
                    self.note(
                        "input queued before the session ended is back in the input box, unsent",
                    );
                }
            }
            RecordBody::InputDelivered(delivered) => self.delivered(delivered.inputs.len()),
            RecordBody::FileAttached(attached) => self.note(&format!("attached {}", attached.path)),
            RecordBody::ImageAttached(attached) => {
                self.note(&format!("attached image {}", attached.path));
            }
            RecordBody::SkillLoaded(loaded) => match &loaded.path {
                Some(path) => self.note(&format!("skill {} loaded from {path}", loaded.name)),
                None => self.note(&format!("built-in skill {} loaded", loaded.name)),
            },
            RecordBody::CommandRan(ran) => self.command_ran(ran),
            RecordBody::Repair(_) => self.note("a torn last record was cut off"),
            RecordBody::Compacted(compacted) => self.note(&match compacted.kept_from - 1 {
                1 => "compacted: turn 1 is now a summary".to_owned(),
                last => format!("compacted: turns 1 to {last} are now a summary"),
            }),
            RecordBody::CompactedInTurn(_) => {
                self.note("compacted: this turn's earlier steps are now a summary");
            }
            RecordBody::Undone(undone) => self.notice(&undone_lines(undone)),
            RecordBody::ToolCall(call) => {
                self.turn.reports_only = false;
                self.turn.delegated = false;
                self.settle(false);
                self.show_activity(call.op, body);
            }
            // Its display is shown when its question opens, which may be
            // after other approvals are answered.
            RecordBody::ApprovalRequested(_) => {
                self.activity.record(body);
            }
            RecordBody::ToolIntent(intent) => {
                self.show_activity(intent.op, body);
                self.delegation(intent);
                // A call the tool rejects leaves the list it last accepted.
                if intent.tool == TodoArgs::NAME
                    && let Ok(list) = TodoArgs::validate(&intent.args)
                {
                    self.todo = (!list.steps().is_empty()).then_some(list);
                }
            }
            RecordBody::ToolOutcome(outcome) => self.tool_outcome(outcome.op, body),
            // A command holds what is queued behind it, as a turn does.
            RecordBody::CommandStarted(_) => self.running = true,
            RecordBody::TurnStarted(started) => {
                self.running = true;
                self.turn = Turn {
                    began: record.millis(),
                    files: 0,
                    reports_only: started.inputs.is_empty(),
                    delegated: false,
                    read_mode: started.mode == PermissionMode::Read,
                };
            }
            RecordBody::Delegated(delegated) => {
                self.turn.delegated = true;
                self.delegated(delegated);
            }
            RecordBody::TurnFiles(files) => self.turn.files = files.files.len(),
            RecordBody::TurnFinished(finished) => self.turn_finished(finished, record.millis()),
            RecordBody::Header(_)
            | RecordBody::Resumed
            | RecordBody::Shutdown(_)
            | RecordBody::Mode(_)
            | RecordBody::RequestStarted(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::FileBefore(_)
            | RecordBody::AgentReport(_)
            | RecordBody::BackgroundCommandEnded(_)
            | RecordBody::ChildOf(_) => {}
        }
    }

    /// Streams reasoning summary text, which only the verbose view shows.
    fn reason(&mut self, op: Op, attempt: u32, text: &str) {
        if self.activity.view() != View::Verbose {
            return;
        }
        match &mut self.reasoning {
            Some(reasoning) if (reasoning.op, reasoning.attempt) == (op, attempt) => {
                reasoning.text.push_str(text);
            }
            _ => {
                self.end_reasoning();
                self.reasoning = Some(Reasoning {
                    op,
                    attempt,
                    text: text.to_owned(),
                });
            }
        }
    }

    fn end_reasoning(&mut self) {
        if let Some(reasoning) = self.reasoning.take() {
            self.finish(reasoning_rows(&reasoning.text));
        }
    }

    fn stream(&mut self, op: Op, attempt: u32, text: &str) {
        let mut reply = match self.reply.take() {
            Some(reply) if (reply.op, reply.attempt) == (op, attempt) => reply,
            other => {
                if let Some(earlier) = other {
                    self.close(earlier);
                }
                Reply {
                    op,
                    attempt,
                    source: String::new(),
                    finished: 0,
                    cuts: Cuts::default(),
                    held: self.folds_reply(),
                }
            }
        };
        reply.source.push_str(text);
        if !reply.held {
            while let Some(rows) = reply.next_piece() {
                self.finish(rows);
            }
        }
        self.reply = Some(reply);
    }

    fn end_reply_of(&mut self, op: Op, attempt: u32) {
        if self
            .reply
            .as_ref()
            .is_some_and(|reply| (reply.op, reply.attempt) == (op, attempt))
        {
            self.end_reply();
        }
    }

    /// Finishes the reply streaming now, if one is.
    pub(super) fn end_reply(&mut self) {
        if let Some(reply) = self.reply.take() {
            self.close(reply);
        }
    }

    fn close(&mut self, mut reply: Reply) {
        if !reply.held {
            self.finish(reply.tail());
            return;
        }
        let mut pieces: Vec<_> = iter::from_fn(|| reply.next_piece()).collect();
        pieces.push(reply.tail());
        pieces.retain(|rows| !rows.is_empty());
        if !pieces.is_empty() {
            self.settling.push(pieces);
        }
    }

    /// Finishes the replies held back, folded if `folded` says, which the
    /// next closing line counts.
    fn settle(&mut self, folded: bool) {
        let replies = mem::take(&mut self.settling);
        if folded {
            self.folded += replies.len();
        }
        for rows in replies.into_iter().flatten() {
            self.push_unit(rows, folded.then(Vec::new), false);
        }
    }

    /// Finishes `row` in one block with a request's failure when that's the
    /// last unit finished, and otherwise as an entry of its own.
    fn finish_failure(&mut self, row: Row) {
        self.end_reasoning();
        let hung = self.failure == Some(self.finished.len());
        self.push_unit(vec![row], None, hung);
        if hung {
            self.failure = Some(self.finished.len());
        }
    }

    /// Ends the turn `finished`, written at `written`, with its line, and
    /// shows what waited for it. A turn that only took in a report, while
    /// another agent is at work, ends without its line.
    fn turn_finished(&mut self, finished: &TurnFinished, written: Option<u64>) {
        self.running = false;
        self.end_reply();
        let completed = finished.reason == TurnEnd::Completed;
        self.settle(completed && self.folds_reply());
        let turn = mem::take(&mut self.turn);
        let quiet = turn.reports_only && self.agents_working && completed;
        if !quiet {
            let took = status::between(turn.began, written);
            let row = turn_end(finished, took, turn.files, self.price);
            let counted =
                (self.folded > 0).then(|| vec![counting(row.clone(), mem::take(&mut self.folded))]);
            self.end_reasoning();
            let hung =
                finished.reason == TurnEnd::Error && self.failure == Some(self.finished.len());
            self.push_unit(vec![row], counted, hung);
        }
        self.release_held();
    }

    fn note(&mut self, note: &str) {
        let rows = vec![note_row(note)];
        self.finish(rows);
    }

    /// Shows how a command you ran ended: its output, and how it ended
    /// only when it failed, the one red row.
    fn command_ran(&mut self, ran: &CommandRan) {
        self.running = false;
        let rows: Vec<Row> = if ran.exit == Some(Exit::Code(0)) {
            changes::result_lines(command_output(&ran.text))
                .map(output_row)
                .collect()
        } else {
            let mut lines = changes::result_lines(&ran.text);
            let ended = lines
                .next()
                .map(|line| styled_row(line, theme::style(Role::Failed)));
            ended.into_iter().chain(lines.map(output_row)).collect()
        };
        self.end_reply();
        self.finish(rows);
        self.release_held();
    }

    /// Whether input waits for the running turn.
    pub(crate) fn holds_input(&self) -> bool {
        self.queued
            .iter()
            .any(|held| matches!(held, Held::Input { .. }))
    }

    /// Moves the first `count` inputs held into the transcript, which the
    /// running turn has just taken; notes made meanwhile wait for its end.
    fn delivered(&mut self, count: usize) {
        let mut taken = 0;
        let mut kept = Vec::with_capacity(self.queued.len());
        for held in mem::take(&mut self.queued) {
            match held {
                Held::Input { text, .. } if taken < count => {
                    taken += 1;
                    self.end_reply();
                    self.finish_message(&text);
                }
                held => kept.push(held),
            }
        }
        self.queued = kept;
    }

    /// Shows everything held, in order, once nothing runs.
    fn release_held(&mut self) {
        for held in mem::take(&mut self.queued) {
            match held {
                Held::Input { text, .. } => self.finish_message(&text),
                Held::Note(rows) => self.finish(rows),
            }
        }
    }

    /// Shows a note of `lines` made outside a turn's own course, placed as
    /// [`Self::show`] places it, so a reply is never split by it.
    pub(crate) fn notice(&mut self, lines: &[impl AsRef<str>]) {
        let rows: Vec<Row> = lines.iter().map(|line| note_row(line.as_ref())).collect();
        self.show(rows);
    }

    /// Shows `rows` at once between turns, and after the running turn's
    /// rows while one runs.
    pub(crate) fn show(&mut self, rows: Vec<Row>) {
        if self.running {
            self.queued.push(Held::Note(rows));
        } else {
            self.end_reply();
            self.finish(rows);
        }
    }

    /// Adds one entry's rows to the finished ones as a unit, after a blank
    /// row when an entry came before.
    pub(super) fn finish(&mut self, rows: Vec<Row>) {
        self.push_unit(rows, None, false);
    }

    /// Which kind of entry `rows` are.
    fn kind(&self, rows: &[Row]) -> Above {
        match rows {
            [row] if row.is_touching() && self.minimal() => Above::Line,
            _ => Above::Entry,
        }
    }

    /// Adds `rows` as a unit, shown as `collapsed` until expanded when
    /// given, and not at all when that's empty, after a blank row when what
    /// came before asks for one, unless the unit is `hung` under it.
    pub(super) fn push_unit(&mut self, rows: Vec<Row>, collapsed: Option<Vec<Row>>, hung: bool) {
        // Reasoning comes before whatever follows it.
        self.end_reasoning();
        self.parent = None;
        if rows.is_empty() {
            return;
        }
        self.settle(false);
        let kind = self.kind(&rows);
        let blank = !hung && self.above.sets_off(kind);
        let blank_whole = !hung && self.above_whole.sets_off(kind);
        let led = |blank: bool, rows: Vec<Row>| -> Vec<Row> {
            blank.then(Row::default).into_iter().chain(rows).collect()
        };
        let at = self.finished.len();
        let mut shown = if let Some(collapsed) = collapsed {
            self.whole.insert(at, led(blank_whole, rows));
            collapsed
        } else {
            // Set off from what's folded above it, once that shows.
            if blank != blank_whole {
                self.whole.insert(at, led(blank_whole, rows.clone()));
            }
            rows
        };
        if !shown.is_empty() {
            shown = led(blank, shown);
            self.above = kind;
        }
        self.above_whole = kind;
        self.finished.push(shown);
    }

    /// Finishes your message `text` as sent: painted, where the theme
    /// paints it, with a painted row above and below that set it apart in
    /// place of blank rows.
    fn finish_message(&mut self, text: &str) {
        let rows = sent_rows(text);
        let Some(fill) = theme::message_fill() else {
            self.finish(rows);
            return;
        };
        let pad = || Row::default().filled(fill);
        let rows = iter::once(pad())
            .chain(rows.into_iter().map(|row| row.filled(fill)))
            .chain([pad()])
            .collect();
        self.push_unit(rows, None, true);
        self.above = Above::Edge;
        self.above_whole = Above::Edge;
    }
}

/// An error that no call's line names: "error:", then `message`, red.
pub(super) fn error_row(message: &str) -> Row {
    styled_row(&format!("error: {message}"), theme::style(Role::Failed)).touching()
}

/// `text` in `style`.
fn styled_row(text: &str, style: Style) -> Row {
    let mut row = Row::default();
    row.push(text, style);
    row
}

/// How a call's output and the numbers beside how something ended are
/// drawn: dim, and upright, since italic is OpenClank's own voice.
pub(super) const OUTPUT_STYLE: Style = Style::new().add_modifier(Modifier::DIM);

/// A line of what a call or a command returned.
pub(super) fn output_row(text: &str) -> Row {
    styled_row(text, OUTPUT_STYLE)
}

fn reasoning_rows(text: &str) -> Vec<Row> {
    text.trim().lines().map(note_row).collect()
}

pub(super) fn note_row(text: &str) -> Row {
    styled_row(text, note_style())
}

/// How a note is drawn: dim and italic.
pub(super) const fn note_style() -> Style {
    Style::new()
        .add_modifier(Modifier::DIM)
        .add_modifier(Modifier::ITALIC)
}

/// What the transcript says of an undo: what it put back, what it left
/// and, when the turn ran commands, that their changes may remain.
fn undone_lines(undone: &Undone) -> Vec<String> {
    let count = |count: usize, one: &str| match count {
        1 => format!("1 {one}"),
        count => format!("{count} {one}s"),
    };
    let done = if undone.failed.is_empty() {
        "Undid"
    } else {
        "Partly undid"
    };
    let mut lines = vec![format!(
        "{done} turn {} (\"{}\"): restored {}, deleted {}.",
        undone.turn,
        undone.input,
        count(undone.restored.len(), "file"),
        undone.deleted.len()
    )];
    lines.extend(
        undone
            .skipped
            .iter()
            .map(|skipped| format!("  left as it is: {skipped}")),
    );
    if !undone.failed.is_empty() {
        lines.push(format!(
            "Could not change {}. Fix the cause and run /undo again.",
            undone.failed.join(", ")
        ));
    }
    let ran = (undone.commands > 0).then(|| {
        let commands = count(
            usize::try_from(undone.commands).unwrap_or(usize::MAX),
            "command",
        );
        format!("ran {commands}")
    });
    let delegated =
        (!undone.agents.is_empty()).then(|| format!("delegated to {}", undone.agents.join(", ")));
    let also: Vec<String> = ran.into_iter().chain(delegated).collect();
    if !also.is_empty() {
        lines.push(format!(
            "It also {}. Changes they made to other files may remain; see /diff.",
            also.join(" and ")
        ));
    }
    lines
}

/// What waits below the running turn: input it hasn't taken, drawn as
/// waiting until it is taken and then as sent, or a note.
enum Held {
    Input { waiting: Vec<Row>, text: String },
    Note(Vec<Row>),
}

impl Held {
    /// The rows shown while it waits.
    const fn rows(&self) -> &Vec<Row> {
        match self {
            Self::Input { waiting: rows, .. } | Self::Note(rows) => rows,
        }
    }
}

/// A message as sent: the selector, then its lines.
fn sent_rows(text: &str) -> Vec<Row> {
    let lead = vec![Span::styled(mark::selector(), row::PROMPT_STYLE)];
    message_rows(text, &lead, Style::new())
}

/// A message waiting for the running turn: ○, and its lines, dim.
fn waiting_rows(text: &str) -> Vec<Row> {
    message_rows(text, &Mark::Waiting.lead(), Mark::Waiting.style())
}

/// `text`'s lines in `style`, the first after `lead` and the rest hung
/// under it.
fn message_rows(text: &str, lead: &[Span<'static>], style: Style) -> Vec<Row> {
    let hang = || vec![Span::raw(row::HANG)];
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            let first = if index == 0 { lead.to_vec() } else { hang() };
            let mut row = Row::new(first, hang());
            row.push(line, style);
            row
        })
        .collect()
}

/// The line a turn ends with: how it ended, its time when its records give
/// one, the files it changed and its cost, or its tokens on a model on this
/// computer.
fn turn_end(finished: &TurnFinished, took: Option<Duration>, files: usize, price: Price) -> Row {
    let (mark, how) = match finished.reason {
        TurnEnd::Completed => (Mark::Finished, "done"),
        TurnEnd::Cancelled => (Mark::Stopped, "cancelled"),
        TurnEnd::Error => (Mark::Failed, "failed"),
        // Written on resume, so its time would count the time between.
        TurnEnd::Interrupted => return note_row("interrupted"),
    };
    let numbers = [
        took.map(status::elapsed),
        (files > 0).then(|| status::files_changed(files)),
        Some(status::amount(price, finished.cost_usd, finished.usage)),
    ];
    let numbers: String = numbers
        .iter()
        .flatten()
        .flat_map(|number| [mark::separator(), number])
        .collect();
    ended_row(mark, how, "", &numbers)
}

/// A line saying how something ended: `mark`, then `how` and `what` it
/// was, if given, red when it failed and plain otherwise, then `numbers`,
/// dim. `what` is cut for the line to fit one row.
pub(crate) fn ended_row(mark: Mark, how: &str, what: &str, numbers: &str) -> Row {
    let style = if mark == Mark::Failed {
        mark.style()
    } else {
        Style::new()
    };
    let mut row = Row::new(mark.lead(), vec![Span::raw("  ")]);
    row.push(how, style);
    if !what.is_empty() {
        row.push_label(&format!(": {what}"), style);
    }
    row.push(numbers, OUTPUT_STYLE);
    row.touching()
}

/// A closing `row` that counts the `replies` folded since the last one.
fn counting(mut row: Row, replies: usize) -> Row {
    let noun = if replies == 1 { "reply" } else { "replies" };
    let count = format!("{}+{replies} {noun} (ctrl+o to expand)", mark::separator());
    row.push_if_it_fits(&count, OUTPUT_STYLE);
    row
}

/// Finds the cuts in a reply as its text grows, resuming where the last
/// search stopped.
#[derive(Default)]
struct Cuts {
    /// The start of the first line not yet complete.
    line: usize,
    /// Whether the line at `line` was already judged as a cut.
    judged: bool,
    /// The fence character and length of the open fenced code block.
    fence: Option<(char, usize)>,
    after_blank: bool,
}

impl Cuts {
    /// The next cut in `source`, which only ever grows.
    fn next(&mut self, source: &str) -> Option<usize> {
        loop {
            let rest = source.get(self.line..).filter(|rest| !rest.is_empty())?;
            if !self.judged {
                self.judged = true;
                if self.after_blank
                    && self.fence.is_none()
                    && !rest.starts_with(char::is_whitespace)
                {
                    return Some(self.line);
                }
            }
            let end = rest.find('\n')?;
            let line = &rest[..end];
            self.fence = fence_after(line, self.fence);
            self.after_blank = line.trim().is_empty();
            self.line += end + 1;
            self.judged = false;
        }
    }
}

/// The open fence after `line`, given the one open before it.
fn fence_after(line: &str, open: Option<(char, usize)>) -> Option<(char, usize)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let marker = &line[indent..];
    let Some(c) = marker.chars().next().filter(|c| matches!(c, '`' | '~')) else {
        return open;
    };
    let length = marker.len() - marker.trim_start_matches(c).len();
    if indent > 3 || length < 3 {
        return open;
    }
    match open {
        None => Some((c, length)),
        Some((open_c, open_length))
            if c == open_c && length >= open_length && marker[length..].trim().is_empty() =>
        {
            None
        }
        Some(_) => open,
    }
}

mod changes;

pub(crate) use changes::{counted, diff_rows, push_counted, todo_step};

/// The line a goal's record shows, with its mark; `None` for the setting,
/// whose condition shows as your message, and for an end the verdict's
/// line already said.
fn goal_line(goal: &Goal) -> Option<(Mark, String)> {
    match goal {
        Goal::Set { .. }
        | Goal::Stopped {
            why: GoalStop::Met | GoalStop::Impossible,
        } => None,
        Goal::Verdict {
            verdict, reason, ..
        } => {
            let mark = match verdict {
                Verdict::NotMet => Mark::Step,
                Verdict::Met => Mark::Finished,
                Verdict::Impossible => Mark::Failed,
            };
            Some((mark, format!("goal {verdict}: {reason}")))
        }
        Goal::Stopped { why } if why.pauses() => {
            Some((Mark::NeedsYou, format!("goal paused: {why}")))
        }
        Goal::Stopped { why } => Some((Mark::Stopped, format!("goal ended: {why}"))),
    }
}

#[cfg(test)]
mod tests;
