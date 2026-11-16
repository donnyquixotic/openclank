//! Records of tool operations, from the call to its outcome.

use serde::{Deserialize, Serialize};

use super::session::SandboxKind;
use super::types::{
    Capture, ContentHash, Envelope, ErrorInfo, JsonObject, Mode, Money, Op, PathRef,
    ProcessIdentity, Rule, Seq, SessionId, SessionSeq, Spill, Touched,
};

/// Where a tool call came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The user's `!command`.
    User,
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
    /// Empty for a user command.
    pub call_id: String,
    pub tool: String,
    pub args_display: String,
    pub origin: Origin,
}

/// What the policy decided about a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

/// The rule behind a decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleRef {
    /// The `policy` record holding the rule.
    pub policy: Seq,
    pub index: u32,
}

/// Why an operation was denied or not executed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenyReason {
    Rule,
    ProtectedPath,
    SecretExclusion,
    CredentialInArguments,
    User,
    Expired,
    /// A crash cut the operation before it ran.
    Resumed,
    /// The block's disposition is not executable.
    Disposition,
    /// The call named no tool the turn offered.
    NotOffered,
}

/// Why the policy denied a call: the subset of [`DenyReason`] a decision
/// can give, which resume copies into an outcome a crash cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyDenial {
    Rule,
    ProtectedPath,
    SecretExclusion,
    CredentialInArguments,
}

impl From<PolicyDenial> for DenyReason {
    fn from(denial: PolicyDenial) -> Self {
        match denial {
            PolicyDenial::Rule => Self::Rule,
            PolicyDenial::ProtectedPath => Self::ProtectedPath,
            PolicyDenial::SecretExclusion => Self::SecretExclusion,
            PolicyDenial::CredentialInArguments => Self::CredentialInArguments,
        }
    }
}

/// The engine evaluated a call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionDecided {
    pub op: Op,
    #[serde(deserialize_with = "super::decode::string")]
    pub decision: Decision,
    /// Outer None is omitted evidence; inner None is an explicit null.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::present_value"
    )]
    pub rule: Option<Option<RuleRef>>,
    pub reason: String,
    /// Outer None is omitted evidence; inner None is an explicit null.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::present_value"
    )]
    pub deny_reason: Option<Option<PolicyDenial>>,
    /// The turn's snapshot, consulted for allow and ask.
    pub policy: Seq,
    /// Consulted for denies, which always win.
    pub live_policy: SessionSeq,
}

/// An approval prompt was shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequested {
    pub op: Op,
    pub intent_hash: ContentHash,
    pub display: String,
    /// What a "yes, for the rest of this session" answer allows; `None` when
    /// the prompt does not offer one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_session: Option<ForSession>,
}

/// What a "yes, for the rest of this session" answer allows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForSession {
    /// Edits without asking.
    Edits,
    /// Reads outside the workspace beneath this directory.
    Reads { directory: PathRef },
}

/// The answer to an approval prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Yes,
    No,
    /// It may, and a rule says so from now on.
    Always,
    /// Resume expired the prompt.
    Expired,
}

/// The user answered, or resume expired the prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalAnswered {
    pub op: Op,
    pub intent_hash: ContentHash,
    pub answer: Answer,
    /// The validated rule an `always` answer creates.
    pub rule: Option<Rule>,
}

/// The expected content of a path about to be written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preimage {
    /// The stored spelling, relative to the worktree.
    pub path: PathRef,
    pub hash: ContentHash,
    /// Read with the hash; absent in records written before modes were.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::present_value"
    )]
    pub mode: Option<Mode>,
}

/// The confinement a tool runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct AppliedSandbox {
    pub applied: SandboxKind,
    pub network: bool,
    /// Signals stayed in the command's tree (Landlock ABI 6 or Seatbelt).
    /// Missing remains unscoped and is not explicit false evidence for a read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signals_scoped: Option<bool>,
}

#[derive(Deserialize)]
struct SandboxFields {
    #[serde(deserialize_with = "super::decode::string")]
    applied: SandboxKind,
    network: bool,
    #[serde(default, deserialize_with = "super::present_value")]
    signals_scoped: Option<bool>,
}

impl<'de> Deserialize<'de> for AppliedSandbox {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let SandboxFields {
            applied,
            network,
            signals_scoped,
        } = super::decode::object(deserializer)?;
        Ok(Self {
            applied,
            network,
            signals_scoped,
        })
    }
}

/// What is about to happen, durable before it does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolIntent {
    pub op: Op,
    pub tool: String,
    /// Verbatim: executable text is never altered.
    #[serde(deserialize_with = "super::decode::object")]
    pub args: Spill<JsonObject>,
    /// Binds this intent to its approval.
    pub intent_hash: ContentHash,
    pub cwd: PathRef,
    /// Outer None is omitted evidence; inner None is an explicit null.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::present_value"
    )]
    pub preimage: Option<Option<Preimage>>,
    /// Intended file contents and mode; absent on in-process reads.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::present_value"
    )]
    pub after: Option<super::AfterImage>,
    pub observed_absent: Vec<PathRef>,
    pub sandbox: AppliedSandbox,
    /// Absence supplies no evidence of in-process read execution.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::present_value"
    )]
    pub read_execution: Option<super::ReadExecution>,
    pub env_policy: ContentHash,
    pub timeout_ms: u64,
    /// The `policy` record in force.
    pub policy: Seq,
    /// Set for `delegate`.
    /// Outer None is omitted evidence; inner None is an explicit null.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::present_value"
    )]
    pub child: Option<Option<SessionId>>,
    /// Set for `delegate`.
    /// Outer None is omitted evidence; inner None is an explicit null.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::present_value"
    )]
    pub child_budget_usd: Option<Option<Money>>,
}

/// The supervisor reported its spawn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessStarted {
    pub op: Op,
    pub supervisor: ProcessIdentity,
    /// The command's group, not the supervisor's.
    pub pgid: u32,
}

/// How a tool operation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Ok,
    Error,
    /// The policy or the user refused it.
    Denied,
    Cancelled,
    Timeout,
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
    Code(i32),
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
    pub pgid: Option<u32>,
    pub reaped: bool,
    pub ownership: Ownership,
}

/// How an edit or a write went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditClass {
    Applied,
    /// The old text was not found.
    NoMatch,
    /// The old text was found more than once.
    Ambiguous,
    /// The file changed since it was read.
    Stale,
    Malformed,
    /// A new file's path was not seen to be absent.
    NotObservedAbsent,
}

/// The classification of an edit's result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditOutcome {
    pub class: EditClass,
}

/// A tool operation ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutcome {
    pub op: Op,
    pub status: ToolStatus,
    pub reason: Option<DenyReason>,
    pub error: Option<ErrorInfo>,
    pub exit: Option<Exit>,
    pub duration_ms: u64,
    /// The bounded text the model receives.
    pub result: Spill<String>,
    pub capture: Option<Capture>,
    pub touched: Option<Vec<Touched>>,
    pub process: Option<ProcessOutcome>,
    pub edit: Option<EditOutcome>,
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

/// What the engine saw after asking a recorded supervisor to stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopObserved {
    Exited,
    /// Its exit was not confirmed: still alive when the wait ran out, or
    /// the wait failed.
    Running,
    /// Nothing was sent: the supervisor exited first, or the signal failed.
    NotSignalled,
}

/// The user settled an open operation or unresolved ownership.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reconciled {
    pub op: Op,
    /// Absent for an acknowledgement of an operation that has its outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    /// At most 4 KiB; may be empty.
    pub note: String,
    pub ownership: OwnershipSettled,
    /// Only with a verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<StopObserved>,
}
