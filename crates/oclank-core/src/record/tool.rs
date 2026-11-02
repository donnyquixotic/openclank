//! Records of tool operations, from the call to its outcome.

use serde::{Deserialize, Serialize};

use super::session::SandboxKind;
use super::types::{
    Capture, ContentHash, Envelope, ErrorInfo, JsonObject, Money, Op, PathRef, ProcessIdentity,
    Rule, Seq, SessionId, SessionSeq, Spill, Touched,
};

/// Where a tool call came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The user's `!command`.
    User,
    /// A block of a model output.
    #[serde(untagged)]
    Model {
        /// The `model_output` record.
        output: Seq,
        /// The block's index.
        index: u32,
    },
}

/// A tool call entered the engine; this record opens the operation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// This record's own `seq`.
    pub op: Op,
    /// The provider's call id, empty for a user command.
    pub call_id: String,
    /// The tool's name.
    pub tool: String,
    /// The arguments for display.
    pub args_display: String,
    /// Where the call came from.
    pub origin: Origin,
}

/// What the policy decided about a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// The call may run.
    Allow,
    /// The user must answer.
    Ask,
    /// The call may not run.
    Deny,
}

/// The rule behind a decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleRef {
    /// The `policy` record holding the rule.
    pub policy: Seq,
    /// The rule's index.
    pub index: u32,
}

/// Why an operation was denied or not executed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenyReason {
    /// A deny rule matched.
    Rule,
    /// The path is protected.
    ProtectedPath,
    /// The path matches a secret exclusion.
    SecretExclusion,
    /// The arguments carry a credential.
    CredentialInArguments,
    /// The user said no.
    User,
    /// The approval expired.
    Expired,
    /// A crash cut the operation before it ran.
    Resumed,
    /// The block's disposition is not executable.
    Disposition,
}

/// The engine evaluated a call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDecided {
    /// The tool operation.
    pub op: Op,
    /// The decision.
    pub decision: Decision,
    /// The rule behind it.
    pub rule: Option<RuleRef>,
    /// The reason, as shown to the user.
    pub reason: String,
    /// The turn's snapshot, consulted for allow and ask.
    pub policy: Seq,
    /// The live policy, consulted for denies.
    pub live_policy: SessionSeq,
}

/// An approval prompt was shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequested {
    /// The tool operation.
    pub op: Op,
    /// The hash of the intent the prompt describes.
    pub intent_hash: ContentHash,
    /// What the prompt showed.
    pub display: String,
}

/// The answer to an approval prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// This operation may run.
    Yes,
    /// It may not.
    No,
    /// It may, and a rule says so from now on.
    Always,
    /// Resume expired the prompt.
    Expired,
}

/// The user answered, or resume expired the prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalAnswered {
    /// The tool operation.
    pub op: Op,
    /// The hash the answer approved.
    pub intent_hash: ContentHash,
    /// The answer.
    pub answer: Answer,
    /// The validated rule an `always` answer creates.
    pub rule: Option<Rule>,
}

/// The expected content of a path about to be written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preimage {
    /// The path.
    pub path: PathRef,
    /// The hash of its current content.
    pub hash: ContentHash,
}

/// The confinement a tool runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedSandbox {
    /// The mechanism applied.
    pub applied: SandboxKind,
    /// Whether the network is open.
    pub network: bool,
}

/// What is about to happen, durable before it does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolIntent {
    /// The tool operation.
    pub op: Op,
    /// The tool's name.
    pub tool: String,
    /// The arguments, verbatim.
    pub args: Spill<JsonObject>,
    /// The hash binding this intent to its approval.
    pub intent_hash: ContentHash,
    /// The working directory.
    pub cwd: PathRef,
    /// The expected content of the path being edited.
    pub preimage: Option<Preimage>,
    /// The paths seen to be absent.
    pub observed_absent: Vec<PathRef>,
    /// The confinement applied.
    pub sandbox: AppliedSandbox,
    /// The hash of the environment policy.
    pub env_policy: ContentHash,
    /// The time limit.
    pub timeout_ms: u64,
    /// The policy in force.
    pub policy: Seq,
    /// The child session, for `delegate`.
    pub child: Option<SessionId>,
    /// The child's budget cap, for `delegate`.
    pub child_budget_usd: Option<Money>,
}

/// The supervisor reported its spawn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessStarted {
    /// The tool operation.
    pub op: Op,
    /// The supervisor's identity.
    pub supervisor: ProcessIdentity,
    /// The process group of the command.
    pub pgid: u32,
}

/// How a tool operation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    /// It succeeded.
    Ok,
    /// It failed.
    Error,
    /// The policy or the user refused it.
    Denied,
    /// The user cancelled it.
    Cancelled,
    /// Its time limit expired.
    Timeout,
    /// It never ran.
    NotExecuted,
    /// A confined operation was cut by a crash; written by resume.
    Interrupted,
    /// The user settled it after a crash.
    Reconciled,
}

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exit {
    /// It exited with this code.
    Code(i32),
    /// A signal killed it.
    Signal(i32),
}

/// Whether anything of an operation's process may have survived it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ownership {
    /// Every descendant was accounted for.
    Known,
    /// A descendant may have outlived the supervisor.
    Unknown,
}

/// What became of an operation's process group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessOutcome {
    /// The process group.
    pub pgid: Option<u32>,
    /// Whether the supervisor reaped it.
    pub reaped: bool,
    /// Whether anything may have survived.
    pub ownership: Ownership,
}

/// How an edit or a write went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditClass {
    /// The change was applied.
    Applied,
    /// The old text was not found.
    NoMatch,
    /// The old text was found more than once.
    Ambiguous,
    /// The file changed since it was read.
    Stale,
    /// The call was malformed.
    Malformed,
    /// A new file's path was not seen to be absent.
    NotObservedAbsent,
}

/// The classification of an edit's result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditOutcome {
    /// What happened.
    pub class: EditClass,
}

/// A tool operation ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutcome {
    /// The tool operation.
    pub op: Op,
    /// How it ended.
    pub status: ToolStatus,
    /// Why it was denied or not executed.
    pub reason: Option<DenyReason>,
    /// The failure, classified.
    pub error: Option<ErrorInfo>,
    /// How its process ended.
    pub exit: Option<Exit>,
    /// How long it ran.
    pub duration_ms: u64,
    /// The bounded text the model receives.
    pub result: Spill<String>,
    /// The state of its captured output.
    pub capture: Option<Capture>,
    /// The paths it changed.
    pub touched: Option<Vec<Touched>>,
    /// What became of its process group.
    pub process: Option<ProcessOutcome>,
    /// How an edit went.
    pub edit: Option<EditOutcome>,
    /// A delegated child's result.
    pub envelope: Option<Envelope>,
}

/// The user's verdict on an uncertain effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The effect happened.
    Done,
    /// It did not.
    Failed,
}

/// The only ownership state a user can record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipSettled {
    /// The user took responsibility for what may have survived.
    Resolved,
}

/// The user settled an open operation or unresolved ownership.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reconciled {
    /// The tool operation.
    pub op: Op,
    /// The verdict.
    pub verdict: Verdict,
    /// The user's note.
    pub note: String,
    /// The settled ownership.
    pub ownership: OwnershipSettled,
}
