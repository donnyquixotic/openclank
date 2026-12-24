//! What each view shows of a session's tool calls and requests, worded once
//! for every front-end: the interface styles what [`Activity`] returns, and
//! `exec` prints it as text. A view changes only what is shown; the model
//! gets the same prompt and results in every one.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::record::{
    Exit, HookRan, HookResult, Money, Op, RecordBody, RequestOutcome, Sandbox, ToolIntent,
    ToolOutcome, ToolStatus,
};
use crate::session::change_display::bounded;
use crate::tools::{
    CHANGED, DelegateArgs, EditArgs, GlobArgs, GrepArgs, ListArgs, ReadArgs, ShellCall, TodoArgs,
    WebFetchArgs, WriteArgs,
};

/// How much a front-end shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// Replies, approvals, errors and the todo list, with one line per
    /// edit, write, command and delegation.
    Minimal,
    /// Minimal's, with edit and write diffs and command output in place of
    /// their lines.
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
    /// What a call returned.
    Result(String),
    /// Why a call didn't end well, and the call, by its own line or else by
    /// its tool, for the line that says how it ended.
    Failed {
        text: String,
        call: String,
        status: ToolStatus,
    },
}

/// What a command's result starts with when it exited with 0.
pub(crate) const SUCCEEDED: &str = "Exit code 0.";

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
    /// The tool's name, as the model called it.
    name: String,
    /// The display's first line once shown, or what a lookup covers.
    line: Option<String>,
    /// Whether its display was an approval's request, which stays shown.
    asked: bool,
    /// Whether it runs a command as you, once it started.
    outside: bool,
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
            EditArgs::NAME | WriteArgs::NAME => Some(Self::Change),
            ShellCall::NAME => Some(Self::Command),
            TodoArgs::NAME => Some(Self::Todo),
            DelegateArgs::NAME => Some(Self::Delegate),
            ReadArgs::NAME | ListArgs::NAME | GlobArgs::NAME | GrepArgs::NAME => Some(Self::Lookup),
            WebFetchArgs::NAME => Some(Self::Fetch),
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

    /// Whether a call under way runs a command outside the sandbox.
    #[must_use]
    pub fn command_outside(&self) -> bool {
        self.calls.values().any(|call| call.outside)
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
                    let shown = Call {
                        tool,
                        name: call.tool.clone(),
                        line: None,
                        asked: false,
                        outside: false,
                    };
                    self.calls.insert(call.op, shown);
                }
                None
            }
            RecordBody::ApprovalRequested(requested) => {
                self.display(requested.op, &requested.display, true)
            }
            RecordBody::ToolIntent(intent) => {
                if let Some(call) = self.calls.get_mut(&intent.op) {
                    call.outside = intent.sandbox == Some(Sandbox::Outside);
                    if matches!(call.tool, Tool::Lookup | Tool::Fetch) {
                        call.line = Some(covered(intent));
                    }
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
    /// every view, since it is what the user decides from, and it stays as
    /// the call's record. Its first line stands for the call when it ends.
    fn display(&mut self, op: Op, display: &str, approval: bool) -> Option<Shown> {
        let call = self.calls.get_mut(&op)?;
        if call.line.is_some() {
            return None;
        }
        call.line = Some(display.lines().next().unwrap_or_default().to_owned());
        call.asked = approval;
        (call.tool.displayed()
            && (approval || self.view != View::Minimal || call.tool == Tool::Todo))
            .then(|| Shown::Display(display.to_owned()))
    }

    fn outcome(&mut self, outcome: &ToolOutcome) -> Option<Shown> {
        let call = self.calls.remove(&outcome.op)?;
        match (call.tool, self.view, &call.line, outcome.exit) {
            // How a command exited follows its line, or the approval's
            // request, which stays as the call's record.
            (Tool::Command, View::Minimal, Some(line), Some(exit)) if !call.asked => {
                Some(Shown::Line(format!("{line} ({})", exited(exit))))
            }
            _ if outcome.status != ToolStatus::Ok => self.failed(call, outcome),
            (Tool::Command, View::Minimal, Some(_), Some(exit)) => {
                Some(Shown::Result(exited(exit)))
            }
            // Only a start in the background ends well with no exit, and what
            // it returned tells the model how to follow it.
            (Tool::Command, View::Minimal, Some(line), None) => Some(if call.asked {
                Shown::Result("background".to_owned())
            } else {
                Shown::Line(format!("{line} (background)"))
            }),
            (Tool::Lookup | Tool::Fetch, View::Verbose, Some(covered), _) => Some(Shown::Line(
                format!("{covered} · {}", lines(&outcome.result)),
            )),
            // The display already showed the list, a lookup shows only in
            // the verbose view, and a delegation's result only tells the
            // model to go on.
            (Tool::Todo | Tool::Lookup | Tool::Fetch, ..)
            | (Tool::Delegate, View::Minimal | View::Normal, ..) => None,
            (Tool::Change | Tool::Mcp, View::Minimal, Some(line), _) => {
                (!call.asked).then(|| Shown::Line(line.clone()))
            }
            // The display said what changed; only the result's word that the
            // file had changed since it was read is news.
            (Tool::Change, View::Normal, Some(_), _) => outcome
                .result
                .ends_with(CHANGED)
                .then(|| Shown::Result(CHANGED.trim_start().to_owned())),
            (Tool::Command, _, _, Some(Exit::Code(0))) => {
                Some(Shown::Result(command_output(&outcome.result).to_owned()))
            }
            _ => Some(Shown::Result(outcome.result.clone())),
        }
    }

    /// What a call that didn't end well shows: why, and what the line
    /// saying how it ended needs, its name and its status. A lookup or a fetch
    /// shows only when refused, or in the verbose view.
    fn failed(&self, call: Call, outcome: &ToolOutcome) -> Option<Shown> {
        let denied = outcome.status == ToolStatus::Denied;
        let text = match (call.tool, &call.line) {
            (Tool::Lookup | Tool::Fetch, _) if !denied && self.view != View::Verbose => {
                return None;
            }
            (Tool::Lookup | Tool::Fetch, Some(covered)) => format!("{covered}: {}", outcome.result),
            (Tool::Lookup | Tool::Fetch, None) => return None,
            (Tool::Command, _) if self.view == View::Minimal => {
                outcome.exit.map_or_else(|| outcome.result.clone(), exited)
            }
            _ => outcome.result.clone(),
        };
        Some(Shown::Failed {
            text,
            call: call.line.unwrap_or(call.name),
            status: outcome.status,
        })
    }
}

/// A command's result that succeeded, without the "Exit code 0." it starts
/// with; what follows it, such as where long output was saved, stays.
#[must_use]
pub fn command_output(result: &str) -> &str {
    let rest = result.strip_prefix(SUCCEEDED).unwrap_or(result);
    rest.strip_prefix(['\n', ' ']).unwrap_or(rest)
}

/// What a call allowed without a prompt showed before it ran, from its
/// recorded `intent`: an edit or a write only as its tool and path, since
/// neither its counts nor its diff are recorded. `None` for a call that
/// showed nothing.
#[must_use]
pub fn recorded_display(intent: &ToolIntent) -> Option<String> {
    match intent.tool.as_str() {
        ShellCall::NAME => {
            let line = format!("$ {}", argument(intent, "command"));
            Some(bounded(&line).into_owned())
        }
        tool @ (EditArgs::NAME | WriteArgs::NAME) => {
            Some(format!("{tool} {}", argument(intent, "path")))
        }
        TodoArgs::NAME => TodoArgs::validate(&intent.args)
            .ok()
            .map(|todo| todo.render()),
        _ => None,
    }
}

/// A `delegate` call's agent and the first line of its task; `None` for
/// another tool's intent.
#[must_use]
pub fn delegation(intent: &ToolIntent) -> Option<(&str, &str)> {
    (intent.tool == DelegateArgs::NAME).then(|| {
        let task = argument(intent, "task").lines().next().unwrap_or_default();
        (argument(intent, "agent"), task)
    })
}

/// A delegation's line: `delegate`, the agent and its task's first line.
#[must_use]
pub fn delegation_line(agent: &str, task: &str) -> String {
    format!("delegate {agent}: {task}")
}

/// A hook run's line: a refusal, a failure, a continuation or an end, and
/// in `view` verbose every other run too; `None` for one not shown.
#[must_use]
pub fn hook_line(ran: &HookRan, view: View) -> Option<String> {
    let (event, command) = (&ran.event, &ran.command);
    Some(match &ran.result {
        HookResult::Refused { reason } => format!("hook `{command}` refused it: {reason}"),
        HookResult::Failed { why } => format!("hook `{command}` failed: {why}"),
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
        GlobArgs::NAME | GrepArgs::NAME => {
            format!("{} {} in {path}", intent.tool, argument(intent, "pattern"))
        }
        WebFetchArgs::NAME => format!("fetch {}", argument(intent, "url")),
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
        .map_or_else(|| "price unknown".to_owned(), Money::shown);
    format!(
        "request: {} input, {} output, {} read from cache, {} written to cache tokens, {cost}",
        usage.input, usage.output, usage.cache_read, usage.cache_write
    )
}

#[cfg(test)]
mod tests;
