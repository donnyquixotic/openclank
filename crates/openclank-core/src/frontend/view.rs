//! What each view shows of a session's tool calls and requests, worded once
//! for every front-end: the interface styles what [`Activity`] returns, and
//! `exec` prints it as text. A view changes only what is shown; the model
//! gets the same prompt and results in every one.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::record::{
    Exit, HookRan, HookResult, Op, RecordBody, RequestOutcome, ToolIntent, ToolOutcome, ToolStatus,
};
use crate::tools::DelegateArgs;

/// How much a front-end shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// Replies, approvals, errors and the todo list, with one line per
    /// edit, write, command and delegation.
    Minimal,
    /// Minimal's, with edit and write diffs, command output and what a
    /// delegation returned in place of their lines.
    #[default]
    Normal,
    /// Normal's, plus a line per lookup, the reasoning summaries and each
    /// request's tokens and cost.
    Verbose,
}

/// What a front-end shows of one tool call or request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// An edit's or a write's header and diff, a command's line, or the
    /// todo list.
    Display(String),
    /// One line standing for a call or a request.
    Line(String),
    /// What a call returned, or why it failed.
    Result { text: String, failed: bool },
}

/// The tool calls under way, and what the view shows of each as its
/// records and changes come.
#[derive(Debug, Default)]
pub struct Activity {
    view: View,
    calls: BTreeMap<Op, Call>,
}

#[derive(Debug)]
struct Call {
    tool: Tool,
    /// The display's first line once shown, or what a lookup covers.
    line: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    /// `edit` or `write`.
    Change,
    Command,
    Todo,
    Delegate,
    /// `read`, `list`, `glob` or `grep`.
    Lookup,
    Fetch,
    /// An MCP server's tool.
    Mcp,
}

impl Tool {
    fn of(name: &str) -> Option<Self> {
        match name {
            "edit" | "write" => Some(Self::Change),
            "shell" => Some(Self::Command),
            "todo" => Some(Self::Todo),
            DelegateArgs::NAME => Some(Self::Delegate),
            "read" | "list" | "glob" | "grep" => Some(Self::Lookup),
            "web_fetch" => Some(Self::Fetch),
            _ if name.starts_with(crate::tools::mcp::PREFIX) => Some(Self::Mcp),
            _ => None,
        }
    }

    /// Whether its display is shown before it runs: a change, a command, a
    /// server's tool or the todo list.
    const fn displayed(self) -> bool {
        matches!(self, Self::Change | Self::Command | Self::Mcp | Self::Todo)
    }
}

impl Activity {
    /// The activity as `view` shows it.
    #[must_use]
    pub const fn new(view: View) -> Self {
        Self {
            view,
            calls: BTreeMap::new(),
        }
    }

    /// The view it shows.
    #[must_use]
    pub const fn view(&self) -> View {
        self.view
    }

    /// Shows as much as `view` does from the next call or request on.
    pub const fn set_view(&mut self, view: View) {
        self.view = view;
    }

    /// Whether the call `op` runs a command.
    #[must_use]
    pub fn is_command(&self, op: Op) -> bool {
        self.tool(op) == Some(Tool::Command)
    }

    /// Whether the call `op` is a fetch.
    #[must_use]
    pub fn is_fetch(&self, op: Op) -> bool {
        self.tool(op) == Some(Tool::Fetch)
    }

    /// Whether the call `op` sets the todo list.
    #[must_use]
    pub fn is_todo(&self, op: Op) -> bool {
        self.tool(op) == Some(Tool::Todo)
    }

    /// Whether the call `op` is of an MCP server's tool.
    #[must_use]
    pub fn is_mcp(&self, op: Op) -> bool {
        self.tool(op) == Some(Tool::Mcp)
    }

    fn tool(&self, op: Op) -> Option<Tool> {
        self.calls.get(&op).map(|call| call.tool)
    }

    /// What `body` shows.
    pub fn record(&mut self, body: &RecordBody) -> Option<Shown> {
        match body {
            RecordBody::ToolCall(call) => {
                if let Some(tool) = Tool::of(&call.tool) {
                    self.calls.insert(call.op, Call { tool, line: None });
                }
                None
            }
            RecordBody::ApprovalRequested(requested) => {
                self.display(requested.op, &requested.display, true)
            }
            RecordBody::ToolIntent(intent) => {
                if let Some(call) = self.calls.get_mut(&intent.op)
                    && matches!(call.tool, Tool::Lookup | Tool::Fetch)
                {
                    call.line = Some(covered(intent));
                }
                None
            }
            RecordBody::ToolOutcome(outcome) => self.outcome(outcome),
            RecordBody::RequestOutcome(outcome) if self.view == View::Verbose => {
                Some(Shown::Line(usage(outcome)))
            }
            _ => None,
        }
    }

    /// What a change allowed without a prompt shows before it runs:
    /// `display`, once per call, except in the minimal view, where the call's
    /// line stands for it once it ends.
    pub fn change(&mut self, op: Op, display: &str) -> Option<Shown> {
        self.display(op, display, false)
    }

    /// Shows `display` once for a displayed call; an approval shows it in
    /// every view, since it is what the user decides from. Its first line
    /// stands for the call when it ends.
    fn display(&mut self, op: Op, display: &str, approval: bool) -> Option<Shown> {
        let call = self.calls.get_mut(&op)?;
        if call.line.is_some() {
            return None;
        }
        call.line = Some(display.lines().next().unwrap_or_default().to_owned());
        (call.tool.displayed()
            && (approval || self.view != View::Minimal || call.tool == Tool::Todo))
            .then(|| Shown::Display(display.to_owned()))
    }

    fn outcome(&mut self, outcome: &ToolOutcome) -> Option<Shown> {
        let call = self.calls.remove(&outcome.op)?;
        let failed = outcome.status != ToolStatus::Ok;
        let denied = outcome.status == ToolStatus::Denied;
        match (call.tool, self.view, call.line, outcome.exit) {
            // The display already showed the list, and the minimal view
            // shows a delegation by its line alone.
            (Tool::Todo, ..) | (Tool::Delegate, View::Minimal, ..) if !failed => None,
            (Tool::Lookup | Tool::Fetch, view, Some(covered), _)
                if denied || view == View::Verbose =>
            {
                Some(if failed {
                    Shown::Result {
                        text: format!("{covered}: {}", outcome.result),
                        failed,
                    }
                } else {
                    Shown::Line(format!("{covered} · {}", lines(&outcome.result)))
                })
            }
            (Tool::Lookup | Tool::Fetch, ..) => None,
            (Tool::Command, View::Minimal, Some(line), Some(exit)) => {
                Some(Shown::Line(format!("{line} ({})", exited(exit))))
            }
            (Tool::Change | Tool::Mcp, View::Minimal, Some(line), _) if !failed => {
                Some(Shown::Line(line))
            }
            _ => Some(Shown::Result {
                text: outcome.result.clone(),
                failed,
            }),
        }
    }
}

/// A `delegate` call's line: the agent and the first line of its task;
/// `None` for another tool's intent.
#[must_use]
pub fn delegation_line(intent: &ToolIntent) -> Option<String> {
    if intent.tool != DelegateArgs::NAME {
        return None;
    }
    let task = argument(intent, "task").lines().next().unwrap_or_default();
    Some(format!("delegate {}: {task}", argument(intent, "agent")))
}

/// A hook run's line: a refusal, a failure, a continuation or an end, and
/// in `view` verbose every other run too; `None` for one not shown.
#[must_use]
pub fn hook_line(ran: &HookRan, view: View) -> Option<String> {
    let (event, command) = (&ran.event, &ran.command);
    Some(match &ran.result {
        HookResult::Refused { reason } => format!("hook `{command}` refused it: {reason}"),
        HookResult::Failed { why } => format!("hook failed: `{command}` {why}"),
        HookResult::Continued { reason } => format!("Stop hook `{command}`: {reason}"),
        HookResult::Ended => format!("Stop hook `{command}` ended the turn"),
        _ if view != View::Verbose => return None,
        HookResult::Added { text } => format!("{event} hook `{command}` added: {text}"),
        HookResult::Nothing => format!("{event} hook `{command}` ran in {} ms", ran.duration_ms),
    })
}

fn argument<'a>(intent: &'a ToolIntent, key: &str) -> &'a str {
    intent
        .args
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// What a lookup covers, as its arguments name it.
fn covered(intent: &ToolIntent) -> String {
    let path = match argument(intent, "path") {
        "" => ".",
        path => path,
    };
    match intent.tool.as_str() {
        "glob" | "grep" => format!("{} {} in {path}", intent.tool, argument(intent, "pattern")),
        "web_fetch" => format!("fetch {}", argument(intent, "url")),
        tool => format!("{tool} {path}"),
    }
}

fn lines(text: &str) -> String {
    match text.lines().count() {
        1 => "1 line".to_owned(),
        count => format!("{count} lines"),
    }
}

fn exited(exit: Exit) -> String {
    match exit {
        Exit::Code(code) => format!("exit {code}"),
        Exit::Signal(signal) => format!("signal {signal}"),
    }
}

/// A request's tokens and cost.
fn usage(outcome: &RequestOutcome) -> String {
    let usage = &outcome.usage;
    let cost = outcome
        .cost_usd
        .map_or_else(|| "price unknown".to_owned(), |cost| format!("${cost}"));
    format!(
        "request: {} input, {} output, {} read from cache, {} written to cache tokens, {cost}",
        usage.input, usage.output, usage.cache_read, usage.cache_write
    )
}

#[cfg(test)]
mod tests;
