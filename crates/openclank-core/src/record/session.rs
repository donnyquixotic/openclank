//! Records of the session's life: its start, mode and model, turns and
//! input, and how it ended.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::tool::Exit;
use super::types::{Money, Op, Seq, SessionId, Spending, Usage};
use crate::provider::ImageKind;

/// The first record of a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// The schema the file is written in.
    pub schema: u32,
    /// The directory the session works in, as `--continue` matches it.
    pub workspace: String,
    /// The session model when the session started.
    pub model: Binding,
    /// The version of the build that started the session.
    pub openclank: String,
    /// Set for a fork: where its records were copied from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked: Option<Forked>,
}

/// The session a fork was copied from, and its last record copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forked {
    pub from: SessionId,
    pub at: Seq,
}

/// A torn final line was cut off when the session was opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repair {
    pub dropped_bytes: u64,
}

/// Why a session ended cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownReason {
    Quit,
    ExecDone,
}

/// The last record of a clean exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shutdown {
    pub reason: ShutdownReason,
}

/// An engine error the user saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineError {
    /// What the error is about, such as `input` or `model`.
    pub class: String,
    /// At most 4 KiB.
    pub message: String,
}

/// A session's permission mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    ReadOnly,
    /// Asks before edits and commands.
    Ask,
    /// Edits freely and asks before commands.
    AutoEdit,
    /// Runs commands inside the required sandbox.
    FullAuto,
}

/// The permission mode from this record on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeSet {
    pub mode: PermissionMode,
}

/// How hard a model should reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Low,
    Medium,
    High,
    Max,
}

/// A model on an endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub endpoint: String,
    /// As the endpoint names it.
    pub model: String,
    pub effort: Option<Effort>,
}

impl fmt::Display for Binding {
    /// As `endpoint/model`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.endpoint, self.model)
    }
}

/// The session model from the next turn on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSet {
    pub model: Binding,
}

/// Where input came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputSource {
    Tui,
    /// Piped to `exec` with no prompt argument.
    Stdin,
    ExecArg,
    /// The task a `delegate` call gave a delegated agent.
    Delegate,
    /// The judge's reason a goal's next turn starts with, which isn't
    /// your message.
    Goal,
    /// A `Stop` hook's reason, which sends the model back to work.
    Hook,
}

/// Whether input arrived between turns or during one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputState {
    /// Nothing was running.
    Immediate,
    /// A turn was running, so it waits for the next one.
    Queued,
}

/// User input, written the moment it arrives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserInput {
    pub text: String,
    pub source: InputSource,
    pub state: InputState,
}

impl UserInput {
    /// The command this input runs when it is a `!command` you typed in the
    /// terminal: everything after the `!`, exactly, when that is not blank.
    /// Text from `exec` or piped in is never a command.
    #[must_use]
    pub fn command(&self) -> Option<&str> {
        command_in(&self.text).filter(|_| self.source == InputSource::Tui)
    }
}

/// The command `text` holds after a leading `!`, if any.
fn command_in(text: &str) -> Option<&str> {
    text.strip_prefix('!')
        .filter(|command| !command.trim().is_empty())
}

/// A `!command` is about to run; written and synced first, so a session
/// that ends while it runs knows it may have completed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandStarted {
    /// The `user_input` record that holds the command.
    pub input: Seq,
}

/// A `!command` the user typed, as it ran without asking.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRan {
    /// The `user_input` record that holds the command.
    pub input: Seq,
    /// `None` when it was stopped or could not start.
    pub exit: Option<Exit>,
    /// How it ended, then its output, as the model receives it.
    pub text: String,
}

/// Queued input given back to the input box unsent, so that no turn
/// delivers it: what a session that ended left queued, when it resumes, and
/// what you take back while a turn runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputReturned {
    /// The `user_input` records given back, in order.
    pub inputs: Vec<Seq>,
    /// Their texts, one per line, as the input box takes them.
    pub text: String,
}

/// Queued input the running turn took at a step, before its next request,
/// after the results of the calls that step answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputDelivered {
    /// The `user_input` records delivered, in order.
    pub inputs: Vec<Seq>,
}

/// The file the `edit` or `write` `op` changes, as it was before its turn,
/// which `/undo` puts back. Written before that call's intent, for the
/// first change of a file in a turn; an existing file's content is kept
/// beside the records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBefore {
    pub op: Op,
    /// Absolute, with links resolved as the change resolved them.
    pub path: String,
    /// `false` when the file did not exist, so `/undo` deletes it.
    pub existed: bool,
}

/// What each file `turn` changed with `edit` or `write` held when the turn
/// ended, so `/undo` can tell a later change apart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnFiles {
    pub turn: u32,
    pub files: Vec<FileAtEnd>,
}

/// One file a turn changed, as the turn left it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAtEnd {
    /// The turn's first change of the file, whose intent names it.
    pub op: Op,
    /// The hash of its content; `None` when it was absent.
    pub hash: Option<String>,
}

/// `/undo` put back the files `turn` changed. The next input tells the
/// model what it did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Undone {
    pub turn: u32,
    /// The turn's first input, as the confirmation and the result name it.
    pub input: String,
    /// Paths as results show them.
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
    /// Each path left as it is for good, with why.
    pub skipped: Vec<String>,
    /// Each path that could not be changed now, with why; while any is,
    /// the turn stays the one `/undo` acts on.
    pub failed: Vec<String>,
    /// The commands the turn ran, whose changes to other files remain.
    pub commands: u32,
    /// The agents the turn delegated to, in order, whose changes to other
    /// files remain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
}

/// The `delegate` call `op` started the agent `agent` in its own session,
/// `child`; synced before the agent starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delegated {
    pub op: Op,
    pub child: SessionId,
    pub agent: String,
    /// Set when the agent runs in the background: the name its thread goes
    /// by, such as `explorer-2`. `None` for an agent the call waits for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Set for a writer in the background: the worktree it works in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<Checkout>,
}

/// A writer's own checkout of the repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// The worktree's folder.
    pub path: String,
    pub branch: String,
    /// The commit it started from.
    pub base: String,
}

/// What a background agent ended with, which the model gets at its next
/// step, or with the next turn when none runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentReport {
    pub child: SessionId,
    /// As its [`Delegated`] names it.
    pub label: String,
    pub ending: AgentEnding,
    /// Its final message, or what stopped it; bounded as a tool result is.
    pub text: String,
    /// For a writer, the files its worktree changed, relative to its top;
    /// empty for one that changed nothing, whose worktree is removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// An apply of a writer's changes, `child`'s, to the user's folder began,
/// as a turn of its own, which `/undo` takes back: each file with the
/// change that first wrote it, whose [`FileBefore`] kept what it held.
/// Synced before anything is written; [`Applied`] or [`ApplyFailed`] says
/// how it ended, and neither after a crash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyStarted {
    pub child: SessionId,
    pub label: String,
    /// Each file, as paths are shown, with its change.
    pub files: Vec<AppliedFile>,
}

/// An apply landed in full: the writer's work is in the user's folder. Its
/// checkout is removed next.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applied {
    pub child: SessionId,
    pub label: String,
    /// As paths are shown.
    pub files: Vec<String>,
}

/// One file an apply writes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedFile {
    pub op: Op,
    pub path: String,
}

/// An apply of `child`'s work failed as it wrote, and what it had written
/// was put back but for `unrestored`: with none, the work is still only in
/// the checkout, and the apply can be tried again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyFailed {
    pub child: SessionId,
    /// The files that couldn't be put back, as paths are shown, each with
    /// why; `/undo` tries them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unrestored: Vec<String>,
}

/// The user discarded a writer's checkout, `child`'s, and its branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discarded {
    pub child: SessionId,
}

/// How a background agent ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentEnding {
    /// It answered; its report starts a turn when none runs.
    Finished,
    /// It stopped on an error.
    Failed,
    /// You stopped it; its report waits for the next turn.
    Stopped,
    /// The session ended while it ran, by a quit or otherwise; its report
    /// waits for the next turn.
    Interrupted,
}

impl AgentEnding {
    /// Whether the report starts a turn when none runs.
    #[must_use]
    pub const fn wakes(self) -> bool {
        matches!(self, Self::Finished | Self::Failed)
    }
}

/// A command the `shell` call `op` started in the background ended, which
/// the model gets at its next step, or with the next turn when none runs.
/// After a crash there is none, until a resume records it interrupted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundCommandEnded {
    pub op: Op,
    pub ending: CommandEnding,
    /// How it exited; `None` when it was stopped, couldn't start, or the
    /// session lost it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<Exit>,
    /// What the model is told: how it ended, and whether `read_output`
    /// reads its output, which is saved whole; bounded as a tool result is.
    pub text: String,
}

/// How a background command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandEnding {
    /// It exited by itself, or couldn't start; its end starts a turn when
    /// none runs.
    Exited,
    /// It was stopped: by `stop_command`, by you, by the end of its thread,
    /// or by a quit. Its end waits for the next turn.
    Stopped,
    /// The session ended without recording its end, so it may still be
    /// running; recorded on resume, and waits for the next turn.
    Interrupted,
}

impl CommandEnding {
    /// Whether the end starts a turn when none runs.
    #[must_use]
    pub const fn wakes(self) -> bool {
        matches!(self, Self::Exited)
    }
}

/// This session is a delegated agent's, which the `delegate` call `op` of
/// the session `parent` started; it follows the header, and no resume
/// opens the session on its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildOf {
    pub parent: SessionId,
    pub op: Op,
}

/// Earlier turns replaced by a summary the model wrote, freeing room in
/// its context window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compacted {
    /// The request that wrote the summary.
    pub op: Op,
    /// The first turn kept as it was; every turn before it is summarized.
    pub kept_from: u32,
    pub summary: String,
}

/// Everything before the model's last reply replaced by a summary the
/// model wrote, the running turn's earlier steps included; the messages
/// that started the turn, that reply and what followed it stay as they
/// were.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactedInTurn {
    /// The request that wrote the summary.
    pub op: Op,
    /// The reply kept, which the summary's request ended before.
    pub kept_reply: Op,
    pub summary: String,
}

/// A file a `user_input` named as `@path`, with the text the model receives
/// after that input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAttached {
    /// The `user_input` record that named it.
    pub input: Seq,
    /// As the input named it.
    pub path: String,
    pub text: String,
}

/// An image a `user_input` named by its path, sent to the model after that
/// input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAttached {
    /// The `user_input` record that named it.
    pub input: Seq,
    /// As the input named it.
    pub path: String,
    pub kind: ImageKind,
    /// The file's bytes, base64-encoded.
    pub data: String,
}

/// The skill a `user_input` invoked as `/name`, with the text the model
/// receives after that input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillLoaded {
    /// The `user_input` record that invoked it.
    pub input: Seq,
    pub name: String,
    /// Its `SKILL.md` file; `None` for a built-in skill.
    pub path: Option<String>,
    pub text: String,
}

/// A turn started; this record delivers its inputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnStarted {
    /// From 1.
    pub turn: u32,
    /// The `user_input` records this turn delivers, in order.
    pub inputs: Vec<Seq>,
    pub mode: PermissionMode,
    pub model: Binding,
}

/// Why a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    Completed,
    Cancelled,
    Error,
    /// The session ended during the turn; written on resume.
    Interrupted,
}

/// A turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnFinished {
    pub turn: u32,
    pub reason: TurnEnd,
    /// How many model steps it took.
    pub steps: u32,
    pub usage: Usage,
    pub cost_usd: Spending,
}

/// What happened to the session's goal, which `/goal` sets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "goal", rename_all = "snake_case")]
pub enum Goal {
    /// Set, replacing any goal before it; its first turn carries the
    /// condition as typed input.
    Set { condition: String },
    /// The judge's answer after a turn, the request `op` that asked.
    Verdict {
        op: Op,
        verdict: Verdict,
        /// One sentence, as the judge gave it.
        reason: String,
    },
    /// Paused or ended, and why.
    Stopped { why: GoalStop },
}

/// The judge's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Met,
    NotMet,
    Impossible,
}

impl fmt::Display for Verdict {
    /// As a goal's line says it, after "goal".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Met => "met",
            Self::NotMet => "not yet met",
            Self::Impossible => "impossible",
        })
    }
}

/// Why a goal stopped: the first eight pause it, kept for your next
/// message; the rest end it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum GoalStop {
    /// Eight turns in a row called no tool.
    NoProgress,
    /// You stopped a turn.
    Stopped,
    /// A request failed after its retries.
    Failed,
    /// The session was opened again.
    Resumed,
    /// The judge's answer was none of the three.
    Unclear,
    /// The conversation is too big for `roles.judge`'s window.
    JudgeWindow,
    /// A `Stop` hook ended the turn.
    Hook,
    /// `exec` reached its spending limit.
    Limit {
        usd: Money,
    },
    Met,
    Impossible,
    /// `/goal clear`, or another goal set in its place.
    Cleared,
    /// A failure only you can fix, such as a refused key or a model that
    /// isn't there.
    Unusable {
        message: String,
    },
}

impl fmt::Display for GoalStop {
    /// Why, as a goal's line says it after "paused:" or "ended:".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoProgress => f.write_str("no tool was called in 8 turns; say what to do next"),
            Self::Stopped => f.write_str("you stopped the turn; reply to go on"),
            Self::Failed => f.write_str("a request failed; reply to go on"),
            Self::Resumed => f.write_str("the session was opened again; reply to go on"),
            Self::Unclear => f.write_str("the judge's answer was unclear; reply to go on"),
            Self::Hook => f.write_str("a Stop hook ended the turn; reply to go on"),
            Self::Limit { usd } => write!(f, "the ${usd} limit was reached"),
            Self::JudgeWindow => f.write_str(
                "the conversation is too big for roles.judge's model; /compact, reply, or unset roles.judge",
            ),
            Self::Met => f.write_str("met"),
            Self::Impossible => f.write_str("impossible"),
            Self::Cleared => f.write_str("cleared"),
            Self::Unusable { message } => write!(f, "{message}; fix it, then run /goal again"),
        }
    }
}

impl GoalStop {
    /// Whether the goal is kept, to continue with your next message.
    #[must_use]
    pub const fn pauses(&self) -> bool {
        matches!(
            self,
            Self::NoProgress
                | Self::Stopped
                | Self::Failed
                | Self::Resumed
                | Self::Unclear
                | Self::JudgeWindow
                | Self::Hook
                | Self::Limit { .. }
        )
    }
}
