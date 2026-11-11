//! Records of the session's life: segments, configuration, turns and input.

use serde::{Deserialize, Serialize};
use std::fmt;

use super::types::{
    ContentHash, Cost, Money, Op, PathRef, PayloadRef, Rule, Seq, SessionId, SessionSeq, Usage,
};
use super::{OfferedTools, Record};

/// The first line of every segment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// Belongs to the segment: one session may mix schemas.
    pub schema: u32,
    pub session: SessionId,
    /// From 1.
    pub segment: u32,
    /// The file name of the preceding segment.
    pub previous: Option<String>,
    /// This header's own `seq`.
    pub first_seq: Seq,
    /// RFC 3339 UTC with milliseconds.
    pub created_at: String,
    /// The version of the build that wrote the segment.
    pub oclank: String,
    pub repository: PathRef,
    pub worktree: PathRef,
    /// Absence preserves historical records and supplies no Git-directory identity.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::present_value"
    )]
    pub git: Option<super::GitDirectories>,
    pub branch: Option<String>,
    /// Set for a child session.
    pub parent: Option<ParentRef>,
    pub title: Option<String>,
}

/// The operation that spawned a child session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ParentRef {
    pub session: SessionId,
    pub op: Op,
}

#[derive(Deserialize)]
struct ParentFields {
    session: SessionId,
    op: Op,
}

impl<'de> Deserialize<'de> for ParentRef {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let ParentFields { session, op } = super::decode::object(deserializer)?;
        Ok(Self { session, op })
    }
}

/// The last line of a segment before rotation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentClosed {
    /// The successor's file name.
    pub next: String,
    /// The successor's complete header line, so that a crash during rotation
    /// is completed from evidence.
    pub next_header: Box<Record>,
}

/// A torn tail was removed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repair {
    pub dropped_bytes: u64,
    /// The first 200 characters of what was removed.
    pub dropped_prefix: String,
}

/// An operation or child the user must settle before work continues.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileEntry {
    pub session: SessionId,
    /// Null for a child that cannot be read.
    pub op: Option<Op>,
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
///
/// Each list holds its leading entries up to a size bound; replay recomputes
/// the full lists, so the record cuts them rather than outgrow its line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resumed {
    /// The last record before this resume began.
    pub from_seq: Seq,
    pub repaired: bool,
    pub reconcile: Vec<ReconcileEntry>,
    pub queued_inputs: Vec<Seq>,
    pub payloads_missing: Vec<String>,
    /// Set only when a list was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted: Option<Omitted>,
}

/// How many entries of each list in [`Resumed`] did not fit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Omitted {
    pub reconcile: u64,
    pub queued_inputs: u64,
    pub payloads_missing: u64,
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
    pub class: String,
    pub message: String,
    pub op: Option<Op>,
}

/// The session title was set or derived.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Title {
    pub text: String,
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

/// The kernel mechanism confining commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxKind {
    /// Linux Landlock with seccomp.
    Landlock,
    Seatbelt,
    None,
}

/// What the sandbox probe found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxState {
    pub available: bool,
    #[serde(deserialize_with = "super::decode::string")]
    pub kind: SandboxKind,
    /// Why it is unavailable.
    pub reason: Option<String>,
}

/// What caused a configuration snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSource {
    Initial,
    Command,
    AlwaysAnswer,
    RulesFile,
    /// Copied from the parent at spawn.
    Parent,
    /// Copied from the root while a child ran.
    ParentUpdate,
    Resume,
}

/// A full snapshot of the permission policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Policy {
    pub mode: PermissionMode,
    /// The recorded mode before resume lowered it; information, never authority.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lowered_from: Option<PermissionMode>,
    /// The allow and ask rules.
    pub rules: Vec<Rule>,
    pub deny_rules: Vec<Rule>,
    pub protected_paths: Vec<String>,
    /// Absence preserves historical records; built-in exclusions are separate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_exclusions: Option<crate::permissions::SecretExclusions>,
    pub sandbox: SandboxState,
    /// History only: the exemption always comes from the current invocation.
    pub no_sandbox_flag: bool,
    pub source: ConfigSource,
    /// The `always` answer this snapshot completes.
    pub from_answer: Option<SessionSeq>,
    /// Set only with `from_answer`, when the answer was closed without
    /// storing its rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declined: Option<GrantDecline>,
}

/// Why an `always` rule was not stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantDecline {
    /// The rule now carries a known credential value or pattern.
    Credential,
    /// The rule fails the grammar this build accepts.
    Invalid,
    /// The rules file has no room for it under the policy bound.
    NoRoom,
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

/// A model bound to a role.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub endpoint: String,
    /// As the endpoint names it.
    pub model: String,
    pub effort: Option<Effort>,
}

impl fmt::Display for Binding {
    /// As `endpoint/model`, the names as recorded.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.endpoint, self.model)
    }
}

/// Spending limits; null means no limit is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budgets {
    pub session_usd: Option<Money>,
    pub task_usd: Option<Money>,
}

/// A full snapshot of the model bindings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bindings {
    pub planner: Binding,
    pub implementer: Binding,
    pub reviewer: Binding,
    pub session_model: Binding,
    pub budgets: Budgets,
    pub style: String,
    pub source: ConfigSource,
}

/// The assembled context at a turn's start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextSummary {
    /// The hash of the stable prefix text.
    pub prefix_hash: ContentHash,
    pub estimated_tokens: u64,
}

/// A turn started; this record is the delivery of its inputs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnStarted {
    /// From 1.
    pub turn: u32,
    /// The inputs this turn consumes, in order.
    pub inputs: Vec<Seq>,
    /// Exact historical offering; absence means unknown, not empty.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::present_value"
    )]
    pub tools: Option<OfferedTools>,
    /// The `policy` record in force.
    pub policy: Seq,
    /// The `bindings` record in force.
    pub bindings: Seq,
    /// 0 for a root session, 1 for a child.
    pub depth: u8,
    pub context: ContextSummary,
}

/// Why a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    Completed,
    Cancelled,
    Budget,
    Error,
    MaxSteps,
    /// A crash cut it; written by resume.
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
    pub cost_usd: Cost,
}

/// Whether an attachment is a file or a directory listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    File,
    Dir,
}

/// Where an attachment's content lives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentBody {
    Content(String),
    Payload(PayloadRef),
}

/// A path resolved into an input when the input arrived.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// As the user named it.
    pub path: PathRef,
    pub kind: AttachmentKind,
    #[serde(flatten)]
    pub body: AttachmentBody,
    pub hash: ContentHash,
}

/// An image snapshotted into a payload when the input arrived.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputImage {
    /// As the user named it.
    pub path: PathRef,
    pub media_type: String,
    pub payload: PayloadRef,
    pub hash: ContentHash,
}

/// Where input came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputSource {
    Tui,
    Stdin,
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
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub images: Vec<InputImage>,
    pub source: InputSource,
    pub state: InputState,
}

/// A slash command was issued; its effects produce their own records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    pub args: String,
    pub source: InputSource,
}
