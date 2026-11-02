//! Records of the session's life: segments, configuration, turns and input.

use serde::{Deserialize, Serialize};

use super::Record;
use super::types::{
    ContentHash, Cost, Money, Op, PathRef, PayloadRef, Rule, Seq, SessionId, SessionSeq, Usage,
};

/// The first line of every segment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// The schema of this segment.
    pub schema: u32,
    /// The session.
    pub session: SessionId,
    /// This segment's number, from 1.
    pub segment: u32,
    /// The file name of the preceding segment.
    pub previous: Option<String>,
    /// This header's own `seq`.
    pub first_seq: Seq,
    /// When the session was created, RFC 3339 UTC with milliseconds.
    pub created_at: String,
    /// The version of the build that wrote the segment.
    pub oclank: String,
    /// The repository root.
    pub repository: PathRef,
    /// The working tree.
    pub worktree: PathRef,
    /// The branch, when one is checked out.
    pub branch: Option<String>,
    /// The parent, for a child session.
    pub parent: Option<ParentRef>,
    /// The session title.
    pub title: Option<String>,
}

/// The operation that spawned a child session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParentRef {
    /// The parent session.
    pub session: SessionId,
    /// The parent's `delegate` operation.
    pub op: Op,
}

/// The last line of a segment before rotation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentClosed {
    /// The file name of the successor.
    pub next: String,
    /// The complete header line the successor will carry.
    pub next_header: Box<Record>,
}

/// A torn tail was removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repair {
    /// How many bytes were removed.
    pub dropped_bytes: u64,
    /// The first 200 characters of what was removed.
    pub dropped_prefix: String,
}

/// An operation or child the user must settle before work continues.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileEntry {
    /// The session holding the operation.
    pub session: SessionId,
    /// The operation; null for a child that cannot be read.
    pub op: Option<Op>,
    /// What needs settling.
    pub kind: ReconcileKind,
}

/// What a [`ReconcileEntry`] asks the user to settle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconcileKind {
    /// An effect that could have reached outside the sandboxed roots.
    UncertainEffect,
    /// A finished operation whose process may have survived it.
    Ownership,
    /// An undo that may have stopped part way.
    Undo,
    /// A child session whose records cannot be read.
    Unreadable,
}

/// Resume finished its automatic writes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resumed {
    /// The last record before this resume began.
    pub from_seq: Seq,
    /// Whether a torn tail was repaired.
    pub repaired: bool,
    /// What the user must settle.
    pub reconcile: Vec<ReconcileEntry>,
    /// The undelivered inputs.
    pub queued_inputs: Vec<Seq>,
    /// The payload keys that could not be found.
    pub payloads_missing: Vec<String>,
}

/// Why a session ended cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownReason {
    /// The user quit.
    Quit,
    /// A headless run finished.
    ExecDone,
}

/// The last record of a clean exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shutdown {
    /// Why the session ended.
    pub reason: ShutdownReason,
}

/// An engine error the user saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineError {
    /// The kind of error.
    pub class: String,
    /// Presentation text.
    pub message: String,
    /// The operation it belongs to.
    pub op: Option<Op>,
}

/// The session title was set or derived.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Title {
    /// The title.
    pub text: String,
}

/// A session's permission mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    /// Reads only.
    ReadOnly,
    /// Asks before edits and commands.
    Ask,
    /// Edits freely and asks before commands.
    AutoEdit,
    /// Runs commands inside the required sandbox.
    FullAuto,
}

/// The kernel mechanism confining commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxKind {
    /// Linux Landlock with seccomp.
    Landlock,
    /// macOS Seatbelt.
    Seatbelt,
    /// No sandbox.
    None,
}

/// What the sandbox probe found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxState {
    /// Whether commands can be confined.
    pub available: bool,
    /// The mechanism in use.
    pub kind: SandboxKind,
    /// Why the sandbox is unavailable.
    pub reason: Option<String>,
}

/// What caused a configuration snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSource {
    /// The session started.
    Initial,
    /// A command changed the configuration.
    Command,
    /// An `always` answer added a rule.
    AlwaysAnswer,
    /// The rules file changed.
    RulesFile,
    /// Copied from the parent at spawn.
    Parent,
    /// Copied from the root while a child ran.
    ParentUpdate,
    /// Written by resume.
    Resume,
}

/// A full snapshot of the permission policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// The permission mode.
    pub mode: PermissionMode,
    /// The allow and ask rules.
    pub rules: Vec<Rule>,
    /// The deny rules.
    pub deny_rules: Vec<Rule>,
    /// The protected path patterns.
    pub protected_paths: Vec<String>,
    /// The sandbox probe's finding.
    pub sandbox: SandboxState,
    /// History only: whether the writing invocation carried `--no-sandbox`.
    pub no_sandbox_flag: bool,
    /// What caused this snapshot.
    pub source: ConfigSource,
    /// The `always` answer this snapshot completes.
    pub from_answer: Option<SessionSeq>,
}

/// How hard a model should reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    /// Low effort.
    Low,
    /// Medium effort.
    Medium,
    /// High effort.
    High,
    /// The most the model offers.
    Max,
}

/// A model bound to a role.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    /// The endpoint.
    pub endpoint: String,
    /// The model, as the endpoint names it.
    pub model: String,
    /// The reasoning effort.
    pub effort: Option<Effort>,
}

/// Spending limits; null means no limit is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budgets {
    /// The limit for the session.
    pub session_usd: Option<Money>,
    /// The limit for one task.
    pub task_usd: Option<Money>,
}

/// A full snapshot of the model bindings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bindings {
    /// The planner role.
    pub planner: Binding,
    /// The implementer role.
    pub implementer: Binding,
    /// The reviewer role.
    pub reviewer: Binding,
    /// The model the session is talking to.
    pub session_model: Binding,
    /// The spending limits.
    pub budgets: Budgets,
    /// The output style.
    pub style: String,
    /// What caused this snapshot.
    pub source: ConfigSource,
}

/// The assembled context at a turn's start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSummary {
    /// The hash of the stable prefix text.
    pub prefix_hash: ContentHash,
    /// The estimated size of the context.
    pub estimated_tokens: u64,
}

/// A turn started; this record is the delivery of its inputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnStarted {
    /// The turn number, from 1.
    pub turn: u32,
    /// The inputs this turn consumes, in order.
    pub inputs: Vec<Seq>,
    /// The policy in force.
    pub policy: Seq,
    /// The bindings in force.
    pub bindings: Seq,
    /// 0 for a root session, 1 for a child.
    pub depth: u8,
    /// The assembled context.
    pub context: ContextSummary,
}

/// Why a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    /// The model stopped.
    Completed,
    /// The user cancelled.
    Cancelled,
    /// A budget tripped.
    Budget,
    /// An error ended it.
    Error,
    /// The step limit tripped.
    MaxSteps,
    /// A crash cut it; written by resume.
    Interrupted,
}

/// A turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnFinished {
    /// The turn number.
    pub turn: u32,
    /// Why it ended.
    pub reason: TurnEnd,
    /// How many model steps it took.
    pub steps: u32,
    /// Its total usage.
    pub usage: Usage,
    /// Its total cost.
    pub cost_usd: Cost,
}

/// Whether an attachment is a file or a directory listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    /// A file.
    File,
    /// A directory.
    Dir,
}

/// Where an attachment's content lives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentBody {
    /// In the record.
    Content(String),
    /// In a payload file.
    Payload(PayloadRef),
}

/// A path resolved into an input when the input arrived.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// The path as the user named it.
    pub path: PathRef,
    /// What the path was.
    pub kind: AttachmentKind,
    /// The resolved content.
    #[serde(flatten)]
    pub body: AttachmentBody,
    /// The hash of the content.
    pub hash: ContentHash,
}

/// An image snapshotted into a payload when the input arrived.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputImage {
    /// The path as the user named it.
    pub path: PathRef,
    /// The image's media type.
    pub media_type: String,
    /// The payload holding the bytes.
    pub payload: PayloadRef,
    /// The hash of the bytes.
    pub hash: ContentHash,
}

/// Where input came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputSource {
    /// The terminal interface.
    Tui,
    /// Standard input.
    Stdin,
    /// The `exec` command's argument.
    ExecArg,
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
    /// The text.
    pub text: String,
    /// Resolved attachments.
    pub attachments: Vec<Attachment>,
    /// Snapshotted images.
    pub images: Vec<InputImage>,
    /// Where it came from.
    pub source: InputSource,
    /// Whether it had to wait.
    pub state: InputState,
}

/// A slash command was issued; its effects produce their own records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    /// The command's name.
    pub name: String,
    /// The command's argument text.
    pub args: String,
    /// Where it came from.
    pub source: InputSource,
}
