//! Hooks: commands from your own configuration that run at three points,
//! with the peers' event names and input fields. `PreToolUse` runs before
//! a command, an edit, a write or an MCP tool, and may refuse it, never
//! allow or change it; `PostToolUse` runs after one and may add to its
//! result; `Stop` runs when the session's turn ends and may send the model
//! back to work, or end the turn. A hook that fails or times out changes
//! nothing.

use std::path::Path;
use std::time::Duration;

use regex::Regex;
use serde_json::{Value, json};

use crate::record::JsonObject;
use crate::tools::{EditArgs, ShellCall, Stop, WriteArgs};

/// The default time a hook has, as the peers give it.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);

/// Where a hook runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Event {
    /// Before a tool call, which a hook may refuse.
    PreToolUse,
    /// After a tool call, whose result a hook may add to.
    PostToolUse,
    /// When the session's turn ends, which a hook may continue or end.
    Stop,
}

impl Event {
    /// The event's name, as hooks and their configuration spell it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::Stop => "Stop",
        }
    }
}

/// One of your hooks.
#[derive(Clone, Debug)]
pub struct Hook {
    /// The tools it runs for, by their hook names; every tool when `None`.
    /// Never set on `Stop`.
    pub matcher: Option<Regex>,
    /// Run by the shell commands use.
    pub command: String,
    /// How long it may run before it's stopped.
    pub timeout: Duration,
}

impl PartialEq for Hook {
    /// The same when they match by the same pattern.
    fn eq(&self, other: &Self) -> bool {
        self.matcher.as_ref().map(Regex::as_str) == other.matcher.as_ref().map(Regex::as_str)
            && self.command == other.command
            && self.timeout == other.timeout
    }
}

impl Eq for Hook {}

/// Your hooks, by event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hooks {
    /// `[[hooks.PreToolUse]]`, in the order the file lists them.
    pub pre_tool_use: Vec<Hook>,
    /// `[[hooks.PostToolUse]]`.
    pub post_tool_use: Vec<Hook>,
    /// `[[hooks.Stop]]`.
    pub stop: Vec<Hook>,
    /// Whether commands run in PowerShell, so a command call is `PowerShell`
    /// to a hook rather than `Bash`.
    pub powershell: bool,
}

impl Hooks {
    /// Whether there are none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.pre_tool_use.is_empty() && self.post_tool_use.is_empty() && self.stop.is_empty()
    }

    /// The hooks `event` runs for the tool a hook knows as `tool`, or for
    /// the turn's end.
    #[must_use]
    pub fn matching(&self, event: Event, tool: Option<&str>) -> Vec<&Hook> {
        let hooks = match event {
            Event::PreToolUse => &self.pre_tool_use,
            Event::PostToolUse => &self.post_tool_use,
            Event::Stop => &self.stop,
        };
        hooks
            .iter()
            .filter(|hook| match (&hook.matcher, tool) {
                (Some(matcher), Some(tool)) => matcher.is_match(tool),
                (None, _) | (Some(_), None) => true,
            })
            .collect()
    }

    /// The name a hook knows the tool `tool` by, and the input it gets: an
    /// edit's or a write's `path` as the peers' `file_path`, and an MCP
    /// tool's arguments as they are; `None` for a tool no hook sees.
    #[must_use]
    pub fn tool(&self, tool: &str, args: &JsonObject) -> Option<(String, Value)> {
        let (name, of_a_file) = match tool {
            ShellCall::NAME if self.powershell => ("PowerShell", false),
            ShellCall::NAME => ("Bash", false),
            EditArgs::NAME => ("Edit", true),
            WriteArgs::NAME => ("Write", true),
            _ if tool.starts_with(crate::tools::mcp::PREFIX) => (tool, false),
            _ => return None,
        };
        let mut input = args.clone();
        if of_a_file && let Some(path) = input.remove("path") {
            input.insert("file_path".to_owned(), path);
        }
        Some((name.to_owned(), Value::Object(input)))
    }
}

/// Runs a hook's command, as you, outside the sandbox, with `input` on its
/// standard input.
pub trait HookRunner: Send + Sync {
    /// Runs `command` in `folder`, the session's own, until it and what it
    /// started end, or `stop` fires, which stops them.
    ///
    /// # Errors
    ///
    /// Returns [`HookError`] when it couldn't start or be waited for, or
    /// was stopped.
    fn run(
        &self,
        command: &str,
        folder: &Path,
        input: &[u8],
        stop: &Stop,
    ) -> Result<HookExit, HookError>;
}

/// Why a hook didn't run to its end, as its failed line says it.
#[expect(
    missing_docs,
    reason = "plain data: each variant's message is its meaning"
)]
#[derive(Debug, thiserror::Error)]
pub enum HookError {
    #[error("couldn't start: {0}")]
    Start(std::io::Error),
    #[error("couldn't be waited for: {0}")]
    Wait(std::io::Error),
    #[error("was stopped")]
    Stopped,
    #[error("timed out")]
    TimedOut,
}

/// How a hook's command ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookExit {
    /// `None` when a signal ended it.
    pub code: Option<i32>,
    /// Where a hook may answer in JSON.
    pub stdout: Vec<u8>,
    /// Where a hook that exits 2 gives its reason.
    pub stderr: Vec<u8>,
}

/// What a hook's ending asks of the work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Go on as if it hadn't run.
    Nothing,
    /// Refuse the call, add to its result, or send the model back to work,
    /// as the event has it, with this reason.
    Block(String),
    /// Added to a call's result.
    Context(String),
    /// End the turn, on `Stop`.
    End,
    /// The hook failed; the work goes on as if it hadn't run.
    Failed(String),
}

/// What `exit`, the end of a hook for `event`, asks: exit 2 blocks with
/// its standard error as the reason, exit 0 may answer in JSON, and
/// anything else is a failure.
#[must_use]
pub fn answer(event: Event, exit: &HookExit) -> Answer {
    match exit.code {
        Some(2) => Answer::Block(String::from_utf8_lossy(&exit.stderr).trim().to_owned()),
        Some(0) => serde_json::from_slice::<Value>(&exit.stdout)
            .map_or(Answer::Nothing, |output| answer_in(event, &output)),
        Some(code) => Answer::Failed(format!("exited {code}")),
        None => Answer::Failed("was ended by a signal".to_owned()),
    }
}

/// What a hook's JSON `output` asks.
fn answer_in(event: Event, output: &Value) -> Answer {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let specific = &output["hookSpecificOutput"];
    if event == Event::Stop && output["continue"] == json!(false) {
        return Answer::End;
    }
    if output["decision"] == json!("block") {
        return Answer::Block(text(&output["reason"]));
    }
    if event == Event::PreToolUse && specific["permissionDecision"] == json!("deny") {
        return Answer::Block(text(&specific["permissionDecisionReason"]));
    }
    match specific["additionalContext"].as_str() {
        Some(context) if event == Event::PostToolUse => Answer::Context(context.to_owned()),
        _ => Answer::Nothing,
    }
}

#[cfg(test)]
mod tests;
