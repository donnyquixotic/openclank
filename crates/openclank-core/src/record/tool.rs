//! Records of tool operations, from the call to its outcome.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::types::{ErrorInfo, JsonObject, Op};
use crate::tools::ShellCall;

/// A tool call of the model's entered the engine; this record opens the
/// operation, and its `seq` is the operation's id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// This record's own `seq`.
    pub op: Op,
    /// The provider's call id, which the result answers.
    pub call_id: String,
    pub tool: String,
    /// The redacted arguments of a call that will never run; empty otherwise.
    pub args_display: String,
}

/// What a "yes, for the rest of this session" answer allows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForSession {
    /// Edits without asking.
    Edits,
    /// Reads outside the workspace beneath this directory.
    Reads { directory: String },
}

/// An approval prompt was shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequested {
    pub op: Op,
    pub display: String,
    /// What a "yes, for the rest of this session" answer allows; `None` when
    /// the prompt does not offer one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_session: Option<ForSession>,
    /// The allow rules an "always" answer saves, or for a fetch the one
    /// host; empty when the prompt does not offer one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub always: Vec<String>,
    /// Whether approving runs the command outside an active sandbox.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside_sandbox: bool,
    /// Why it asks, which the question shows while it's open; empty when
    /// nothing says why.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// A digest of the call's tool and arguments, equal for the same call
    /// in this run, so a front-end can tell two requests for one call from
    /// two that only display alike.
    pub call: u64,
}

/// The answer to an approval prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Yes,
    No,
    /// Yes, and a rule says so from now on.
    Always,
}

/// The user answered an approval prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalAnswered {
    pub op: Op,
    pub answer: Answer,
    /// The allow rules an "always" answer saved, or for a fetch its host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub always: Vec<String>,
}

/// What is about to run. A command's or an edit's is synced before it runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolIntent {
    pub op: Op,
    pub tool: String,
    pub args: JsonObject,
    /// Where a command runs; `None` for every other tool, and in records
    /// older than the sandbox, whose commands ran outside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<Sandbox>,
}

impl ToolIntent {
    /// The command, as written, that the call started in the background.
    /// Such an intent is written only as its command starts.
    #[must_use]
    pub fn background_command(&self) -> Option<&str> {
        let started =
            self.tool == ShellCall::NAME && self.args.get("background") == Some(&true.into());
        let command = self.args.get("command").and_then(Value::as_str);
        started.then(|| command.unwrap_or_default())
    }
}

/// Where a command runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sandbox {
    /// In the sandbox, as auto runs what it doesn't ask about.
    Sandboxed,
    /// In the sandbox with the network, which your configuration turns on.
    SandboxedWithNetwork,
    /// As you.
    Outside,
}

/// How a tool operation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Ok,
    Error,
    /// A rule, a restriction or the user refused it.
    Denied,
    Cancelled,
    Timeout,
    NotExecuted,
    /// The session ended after its intent and before its outcome, so it may
    /// have completed; written on resume.
    Interrupted,
}

/// Why an operation was denied or did not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenyReason {
    Rule,
    ProtectedPath,
    SecretExclusion,
    User,
    /// The stream delivered the call broken, so it was never executable.
    Rejected,
    /// The call named no tool the turn offered.
    NotOffered,
    /// One of your `PreToolUse` hooks refused it.
    Hook,
}

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exit {
    Code(i32),
    Signal(i32),
}

/// How an edit or a write went, counted per model.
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
    pub result: String,
    /// Set for an edit or a write.
    pub edit: Option<EditClass>,
}

/// One of your hooks ran.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookRan {
    /// The call it ran for; `None` at a turn's end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<Op>,
    /// `PreToolUse`, `PostToolUse` or `Stop`.
    pub event: String,
    /// As your configuration has it.
    pub command: String,
    pub result: HookResult,
    pub duration_ms: u64,
}

/// What a hook's run did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum HookResult {
    /// Nothing changed.
    Nothing,
    /// It refused the call, with its reason, redacted.
    Refused { reason: String },
    /// This, redacted and bounded, joins the call's result.
    Added { text: String },
    /// It sent the model back to work, with its reason.
    Continued { reason: String },
    /// It ended the turn.
    Ended,
    /// It failed, and changed nothing.
    Failed { why: String },
}
