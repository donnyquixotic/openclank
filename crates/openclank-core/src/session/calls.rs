//! Answering the tool uses of a model output, in block order. A call the
//! assembler rejected is answered by its disposition, and one naming a tool
//! the turn did not offer as not offered, both before its arguments are
//! read; an offered call in a stopping turn is answered without running.
//! Only then are its arguments checked against the tool's schema, and a
//! valid call admitted.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::num::NonZeroUsize;

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::admit::{Admitted, Ran, STOPPING};
use super::edit::AdmittedWrite;
use super::{Session, SessionError};
use crate::agents::Agents;
use crate::frontend::EventKind;
use crate::provider::{ContentBlock, Disposition, RejectReason, ToolSpec};
use crate::record::{
    DenyReason, ErrorClass, ErrorInfo, JsonObject, Op, PermissionMode, RecordBody, ToolCall,
    ToolIntent, ToolStatus,
};
use crate::tools::command::{CommandBackend, Shell};
use crate::tools::mcp::McpServers;
use crate::tools::web_fetch::Fetcher;
use crate::tools::{
    DelegateArgs, FileTools, ReadOutputArgs, ReadTool, ShellCall, StopCommandArgs, TodoArgs,
    WebFetchArgs, WriteTool,
};

/// The tools a session can offer a model, by name, which tells a call
/// naming a tool left out of the turn from one naming no tool at all.
#[derive(Clone, Debug, Default)]
pub(super) struct Registry {
    names: BTreeSet<String>,
}

impl Registry {
    /// What the model is told about a call naming `name`, which the turn
    /// did not offer.
    pub(super) fn not_offered(&self, name: &str) -> String {
        if self.names.contains(name) {
            format!(
                "The tool \"{name}\" is not available this turn; use only the tools offered in this request."
            )
        } else {
            format!("No tool named \"{name}\" exists; use only the tools offered in this request.")
        }
    }
}

/// The file tools when `files` is set, the shell when `shell` is, and
/// `delegate` with the file tools when `delegate` is.
pub(super) fn registry(files: bool, shell: bool, delegate: bool) -> Registry {
    let mut tools = Registry::default();
    if files {
        let names = ReadTool::ALL
            .map(ReadTool::name)
            .into_iter()
            .chain(WriteTool::ALL.map(WriteTool::name));
        tools.names.extend(names.map(str::to_owned));
    }
    if shell {
        tools.names.insert("shell".into());
    }
    if files && delegate {
        tools.names.insert(DelegateArgs::NAME.into());
    }
    tools
}

/// What the model is told about a call the assembler rejected.
const fn rejected(reason: RejectReason) -> &'static str {
    match reason {
        RejectReason::Unparsed => "arguments were not valid JSON",
        RejectReason::Incomplete => "arguments were incomplete when the stream ended",
        RejectReason::Duplicate => "duplicate call",
    }
}

/// A tool a turn offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tool {
    Read(ReadTool),
    Write(WriteTool),
    Shell,
    Todo,
    ReadOutput,
    StopCommand,
    WebFetch,
    Delegate,
}

impl Tool {
    const fn name(self) -> &'static str {
        match self {
            Self::Read(tool) => tool.name(),
            Self::Write(tool) => tool.name(),
            Self::Shell => "shell",
            Self::Todo => TodoArgs::NAME,
            Self::ReadOutput => ReadOutputArgs::NAME,
            Self::StopCommand => StopCommandArgs::NAME,
            Self::WebFetch => WebFetchArgs::NAME,
            Self::Delegate => DelegateArgs::NAME,
        }
    }

    /// Its definition, `delegate`'s describing `delegation` and `shell`'s
    /// describing the shell its commands run in.
    fn spec(self, delegation: Delegation<'_>, shell: Shell) -> ToolSpec {
        match self {
            Self::Read(tool) => tool.spec(),
            Self::Write(tool) => tool.spec(),
            Self::Shell => ShellCall::spec(shell),
            Self::Todo => TodoArgs::spec(),
            Self::ReadOutput => ReadOutputArgs::spec(),
            Self::StopCommand => StopCommandArgs::spec(),
            Self::WebFetch => WebFetchArgs::spec(),
            Self::Delegate => DelegateArgs::spec(&delegation.agents.listing(), delegation.at_once),
        }
    }
}

/// The agents `delegate` offers, and how many may run at once.
#[derive(Clone, Copy)]
pub(super) struct Delegation<'a> {
    pub(super) agents: &'a Agents,
    pub(super) at_once: NonZeroUsize,
}

/// The tools a turn offers, frozen with their definitions when it starts;
/// a turn that offers none has no offering.
pub(super) struct Offering {
    files: Option<Arc<FileTools>>,
    shell: Option<Arc<dyn CommandBackend>>,
    fetcher: Option<Arc<dyn Fetcher>>,
    /// By the UTF-8 bytes of their names.
    tools: Vec<Tool>,
    mcp: Option<Arc<dyn McpServers>>,
    /// The built-in tools', then the servers' by name as they were when the
    /// turn started; never empty.
    specs: Vec<ToolSpec>,
}

impl Offering {
    /// The tools `mode` offers among those `allowed` names, all when it is
    /// `None`, or `None` when there are none. Read-only offers no edit tool.
    /// The shell runs in the file tools' workspace, so it is offered only
    /// with them, and so is `delegate`, when `delegation` has agents;
    /// `web_fetch` is offered in every mode, since it asks outside the
    /// documentation list, and so are the servers' tools, which ask unless a
    /// rule allows them.
    pub(super) fn of(
        files: Option<&Arc<FileTools>>,
        shell: Option<&Arc<dyn CommandBackend>>,
        fetcher: Option<&Arc<dyn Fetcher>>,
        mcp: Option<&Arc<dyn McpServers>>,
        delegation: Delegation<'_>,
        mode: PermissionMode,
        allowed: Option<&[&str]>,
    ) -> Option<Self> {
        let shell = shell.filter(|_| files.is_some());
        let reads = files.map(|_| ReadTool::ALL.map(Tool::Read));
        let writes = files
            .filter(|_| offers_edits(mode))
            .map(|_| WriteTool::ALL.map(Tool::Write));
        let mut tools: Vec<Tool> = reads.into_iter().flatten().collect();
        tools.extend(writes.into_iter().flatten());
        tools.extend(
            shell
                .iter()
                .flat_map(|_| [Tool::Shell, Tool::ReadOutput, Tool::StopCommand]),
        );
        tools.extend(fetcher.map(|_| Tool::WebFetch));
        tools.extend(
            files
                .filter(|_| !delegation.agents.is_empty())
                .map(|_| Tool::Delegate),
        );
        // The list of steps goes with the tools that do the steps.
        if !tools.is_empty() {
            tools.push(Tool::Todo);
        }
        let mut mcp_tools = mcp.map(|servers| servers.tools()).unwrap_or_default();
        if let Some(allowed) = allowed {
            tools.retain(|tool| allowed.contains(&tool.name()));
            mcp_tools.retain(|tool| allowed.contains(&tool.name.as_str()));
        }
        tools.sort_by_key(|tool| tool.name().as_bytes());
        mcp_tools.sort_by(|one, other| one.name.cmp(&other.name));
        let specs: Vec<ToolSpec> = tools
            .iter()
            .map(|tool| {
                tool.spec(
                    delegation,
                    shell.map_or(Shell::Posix, |shell| shell.shell()),
                )
            })
            .chain(mcp_tools)
            .collect();
        (!specs.is_empty()).then(|| Self {
            files: files.cloned(),
            shell: shell.cloned(),
            fetcher: fetcher.cloned(),
            tools,
            mcp: mcp.cloned(),
            specs,
        })
    }

    /// The definitions every request of the turn carries.
    pub(super) fn specs(&self) -> &[ToolSpec] {
        &self.specs
    }

    /// The first of `args` the built-in tool `name` doesn't take, by the
    /// schema offered for it; a server's tool is left to its server.
    fn unknown_argument(&self, name: &str, args: &JsonObject) -> Option<String> {
        let spec = self.specs[..self.tools.len()]
            .iter()
            .find(|spec| spec.name == name)?;
        let properties = spec.parameters.get("properties")?.as_object()?;
        args.keys()
            .find(|key| !properties.contains_key(*key))
            .cloned()
    }

    /// The offered tool named exactly `name`, with the backend it runs on.
    fn offered(&self, name: &str) -> Option<Offered> {
        if self.specs[self.tools.len()..]
            .iter()
            .any(|spec| spec.name == name)
        {
            return self
                .mcp
                .clone()
                .map(|servers| Offered::Mcp(servers, name.to_owned()));
        }
        let tool = self
            .tools
            .iter()
            .copied()
            .find(|tool| tool.name() == name)?;
        match tool {
            Tool::Shell => self
                .shell
                .clone()
                .zip(self.files.clone())
                .map(|(shell, files)| Offered::Shell(shell, files)),
            Tool::Read(tool) => self.files.clone().map(|files| Offered::Read(tool, files)),
            Tool::Write(tool) => self.files.clone().map(|files| Offered::Write(tool, files)),
            Tool::Todo => Some(Offered::Todo),
            Tool::ReadOutput => Some(Offered::ReadOutput),
            Tool::StopCommand => Some(Offered::StopCommand),
            Tool::WebFetch => self.fetcher.clone().map(Offered::WebFetch),
            Tool::Delegate => Some(Offered::Delegate),
        }
    }
}

/// An offered tool and the backend that performs it.
enum Offered {
    Shell(Arc<dyn CommandBackend>, Arc<FileTools>),
    Read(ReadTool, Arc<FileTools>),
    Write(WriteTool, Arc<FileTools>),
    Todo,
    ReadOutput,
    StopCommand,
    WebFetch(Arc<dyn Fetcher>),
    Delegate,
    /// A server's tool, by name.
    Mcp(Arc<dyn McpServers>, String),
}

/// Whether `mode` offers the edit tools.
const fn offers_edits(mode: PermissionMode) -> bool {
    match mode {
        PermissionMode::Ask | PermissionMode::AutoEdit | PermissionMode::FullAuto => true,
        PermissionMode::ReadOnly => false,
    }
}

/// A tool use of a model output, as its call records it, and how it is
/// answered, decided before its arguments are read.
pub(super) struct ToolUse {
    id: String,
    name: String,
    /// The digest an approval of it carries.
    call: u64,
    /// The redacted copy of a rejected call's arguments; empty otherwise.
    display: String,
    route: Route,
}

/// How a call is answered.
enum Route {
    Shell(Arc<dyn CommandBackend>, Arc<FileTools>, JsonObject),
    Rejected(RejectReason),
    /// The text names the tool as unavailable this turn or as unknown.
    NotOffered(String),
    /// The turn is stopping, so the offered call does not run.
    Stopping,
    /// A call to the built-in tool named first carries the argument named
    /// second, which the tool doesn't take.
    UnknownArgument(String, String),
    Read(ReadTool, Arc<FileTools>, JsonObject),
    Write(WriteTool, Arc<FileTools>, JsonObject),
    Todo(JsonObject),
    ReadOutput(JsonObject),
    StopCommand(JsonObject),
    WebFetch(Arc<dyn Fetcher>, JsonObject),
    Delegate(JsonObject),
    Mcp(Arc<dyn McpServers>, String, JsonObject),
}

/// The tool uses of `content`, in block order, as `offering` answers them
/// and `tools` names what it leaves out; in a `stopping` turn no call keeps
/// its arguments.
pub(super) fn tool_uses(
    content: &[ContentBlock],
    offering: Option<&Offering>,
    tools: &Registry,
    stopping: bool,
) -> Vec<ToolUse> {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse {
                id,
                name,
                disposition,
                args,
                display,
            } => {
                let offered = offering.and_then(|offering| offering.offered(name));
                let (display, route) = match (disposition, offered) {
                    (Disposition::NotExecutable(reason), _) => (
                        display.clone().unwrap_or_default(),
                        Route::Rejected(*reason),
                    ),
                    (Disposition::Executable, None) => {
                        (String::new(), Route::NotOffered(tools.not_offered(name)))
                    }
                    (Disposition::Executable, Some(_)) if stopping => {
                        (String::new(), Route::Stopping)
                    }
                    (Disposition::Executable, Some(offered)) => {
                        let unknown =
                            offering.and_then(|offering| offering.unknown_argument(name, args));
                        let route = match unknown {
                            Some(argument) => Route::UnknownArgument(name.clone(), argument),
                            None => offered.route(args.clone()),
                        };
                        (String::new(), route)
                    }
                };
                Some(ToolUse {
                    id: id.clone(),
                    name: name.clone(),
                    call: call_digest(name, args),
                    display,
                    route,
                })
            }
            _ => None,
        })
        .collect()
}

impl Offered {
    /// How a call of this offered tool with `args` runs.
    fn route(self, args: JsonObject) -> Route {
        match self {
            Self::Shell(backend, files) => Route::Shell(backend, files, args),
            Self::Read(tool, backend) => Route::Read(tool, backend, args),
            Self::Write(tool, backend) => Route::Write(tool, backend, args),
            Self::Todo => Route::Todo(args),
            Self::ReadOutput => Route::ReadOutput(args),
            Self::StopCommand => Route::StopCommand(args),
            Self::WebFetch(fetcher) => Route::WebFetch(fetcher, args),
            Self::Delegate => Route::Delegate(args),
            Self::Mcp(servers, name) => Route::Mcp(servers, name, args),
        }
    }
}

impl Session {
    /// Records a call and answers it for each of `uses`, in block order, and
    /// says whether a read stopped. In a `stopping` turn, once `cancel`
    /// fires, or after a read stopped, no further call runs.
    pub(super) async fn answer(
        &mut self,
        uses: Vec<ToolUse>,
        stopping: bool,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let mut ran = Ran::Finished;
        for ToolUse {
            id,
            name,
            call,
            display,
            route,
        } in uses
        {
            self.call = call;
            let op = self.writer.next_seq();
            let stopping = stopping || ran != Ran::Finished || cancel.is_cancelled();
            let route = stopped_if(route, stopping);
            // Only a call your hooks may see keeps its arguments for them.
            let hooked = hooked_args(&route)
                .filter(|_| !self.hooks.is_empty())
                .cloned();
            self.append(RecordBody::ToolCall(ToolCall {
                op,
                call_id: id.clone(),
                tool: name.clone(),
                args_display: display,
            }))?;
            if let Some(args) = &hooked
                && let Some(refused) = self.hooks_before((op, &id), &name, args, cancel).await?
            {
                let reason = Some(DenyReason::Hook);
                self.finish_call(op, ToolStatus::Denied, reason, None, 0, &refused)?;
                continue;
            }
            // A cancel while a hook ran stops the call too.
            let route = stopped_if(route, cancel.is_cancelled());
            if let Some(next) = self.dispatch(op, route, cancel).await? {
                ran = next;
            }
            if let Some(args) = &hooked {
                self.hooks_after((op, &id), &name, args, cancel).await?;
            }
        }
        Ok(ran)
    }

    /// Answers the call `op` as `route` says; returns how a call that ran
    /// ended, for those that can stop the turn's reads.
    async fn dispatch(
        &mut self,
        op: Op,
        route: Route,
        cancel: &CancellationToken,
    ) -> Result<Option<Ran>, SessionError> {
        match route {
            Route::Shell(backend, files, args) => match ShellCall::validate(&args) {
                Ok(call) => {
                    return Ok(Some(
                        self.run_shell(op, backend, &files, args, call, cancel)
                            .await?,
                    ));
                }
                Err(_) => self.invalid_arguments(op, "shell", None)?,
            },
            Route::Rejected(reason) => {
                self.not_executed(op, Some(DenyReason::Rejected), rejected(reason))?;
            }
            Route::NotOffered(text) => {
                self.not_executed(op, Some(DenyReason::NotOffered), &text)?;
            }
            Route::Stopping => self.not_executed(op, None, STOPPING)?,
            Route::UnknownArgument(tool, argument) => {
                self.invalid_arguments(op, &tool, Some(&argument))?;
            }
            Route::Read(tool, backend, args) => match tool.validate(&args) {
                Ok(call) => {
                    let admitted = Admitted {
                        op,
                        tool,
                        args,
                        call,
                    };
                    return Ok(Some(self.run_read(backend, admitted, cancel).await?));
                }
                Err(_) => self.invalid_arguments(op, tool.name(), None)?,
            },
            Route::Todo(args) => match TodoArgs::validate(&args) {
                Ok(todo) => self.set_todo(op, args, &todo)?,
                Err(_) => self.invalid_arguments(op, TodoArgs::NAME, None)?,
            },
            Route::ReadOutput(args) => match ReadOutputArgs::validate(&args) {
                Ok(call) => self.read_output(op, args, &call)?,
                Err(_) => self.invalid_arguments(op, ReadOutputArgs::NAME, None)?,
            },
            Route::StopCommand(args) => match StopCommandArgs::validate(&args) {
                Ok(call) => self.stop_command(op, args, call).await?,
                Err(_) => self.invalid_arguments(op, StopCommandArgs::NAME, None)?,
            },
            Route::WebFetch(fetcher, args) => {
                return Ok(Some(self.web_fetch(op, fetcher, args, cancel).await?));
            }
            Route::Mcp(servers, name, args) => {
                return Ok(Some(self.mcp_call(op, servers, name, args, cancel).await?));
            }
            Route::Delegate(args) => match DelegateArgs::validate(&args) {
                Ok(call) => self.delegate(op, args, call, cancel).await?,
                Err(_) => self.invalid_arguments(op, DelegateArgs::NAME, None)?,
            },
            Route::Write(tool, backend, args) => match tool.validate(&args) {
                Ok(call) => {
                    let admitted = AdmittedWrite { op, args, call };
                    return Ok(Some(self.run_write(backend, admitted, cancel).await?));
                }
                Err(_) => self.invalid_arguments(op, tool.name(), None)?,
            },
        }
        Ok(None)
    }

    /// Replaces the model's list of steps with `todo`, shows it, and
    /// records the call.
    fn set_todo(&mut self, op: Op, args: JsonObject, todo: &TodoArgs) -> Result<(), SessionError> {
        self.append(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: TodoArgs::NAME.to_owned(),
            args,
            sandbox: None,
        }))?;
        let display = todo.render();
        self.emit(EventKind::Change {
            op,
            display: display.clone(),
        });
        self.finish_call(op, ToolStatus::Ok, None, None, 0, &display)
    }

    /// Answers a call to `name` whose arguments fail its schema, before any
    /// permission is decided, naming
    /// the `unknown` argument it carries, if that's why, so the model can
    /// leave it out next time.
    pub(super) fn invalid_arguments(
        &mut self,
        op: Op,
        name: &str,
        unknown: Option<&str>,
    ) -> Result<(), SessionError> {
        let text = match unknown {
            Some(argument) => format!(
                "Invalid arguments for \"{name}\": unknown argument `{argument}`; follow the tool's parameter schema."
            ),
            None => {
                format!("Invalid arguments for \"{name}\"; follow the tool's parameter schema.")
            }
        };
        let error = ErrorInfo {
            class: ErrorClass::PreExecution,
            message: text.clone(),
        };
        self.finish_call(op, ToolStatus::Error, None, Some(error), 0, &text)
    }
}

/// A digest of a call to `name` with `args`: the same for the same call,
/// which "don't ask again" answers with the one it was given for. A
/// command's timeout is left out, since how long it may run changes
/// nothing its approval decides.
fn call_digest(name: &str, args: &JsonObject) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    for (key, value) in args {
        if name == Tool::Shell.name() && key == "timeout_s" {
            continue;
        }
        key.hash(&mut hasher);
        value.to_string().hash(&mut hasher);
    }
    hasher.finish()
}

/// `route`, or [`Route::Stopping`] for a call that stops when `stopping`.
fn stopped_if(route: Route, stopping: bool) -> Route {
    if stopping && runs(&route) {
        Route::Stopping
    } else {
        route
    }
}

/// Whether `route` runs a tool, which a stopping turn doesn't; every
/// variant is named, so a new one decides.
const fn runs(route: &Route) -> bool {
    match route {
        Route::Shell(..)
        | Route::Read(..)
        | Route::Write(..)
        | Route::ReadOutput(_)
        | Route::StopCommand(_)
        | Route::Todo(_)
        | Route::WebFetch(..)
        | Route::Delegate(_)
        | Route::Mcp(..) => true,
        Route::Rejected(_)
        | Route::NotOffered(_)
        | Route::Stopping
        | Route::UnknownArgument(..) => false,
    }
}

/// The arguments of a call your tool hooks see: a command, an edit or a
/// write, and an MCP server's tool.
const fn hooked_args(route: &Route) -> Option<&JsonObject> {
    match route {
        Route::Shell(_, _, args) | Route::Write(_, _, args) | Route::Mcp(_, _, args) => Some(args),
        Route::Read(..)
        | Route::Todo(_)
        | Route::ReadOutput(_)
        | Route::StopCommand(_)
        | Route::WebFetch(..)
        | Route::Delegate(_)
        | Route::Rejected(_)
        | Route::NotOffered(_)
        | Route::Stopping
        | Route::UnknownArgument(..) => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_calls_digest_is_the_same_only_for_the_same_tool_and_arguments() {
        let args = |path: &str| {
            json!({ "path": path, "content": "x" })
                .as_object()
                .cloned()
                .unwrap()
        };
        assert_eq!(
            call_digest("mcp__fs__write", &args("a")),
            call_digest("mcp__fs__write", &args("a"))
        );
        assert_ne!(
            call_digest("mcp__fs__write", &args("a")),
            call_digest("mcp__fs__write", &args("b"))
        );
        assert_ne!(
            call_digest("mcp__fs__write", &args("a")),
            call_digest("mcp__fs__edit", &args("a"))
        );
    }

    #[test]
    fn a_commands_digest_leaves_out_its_timeout_and_nothing_else() {
        let shell =
            |args: serde_json::Value| call_digest(Tool::Shell.name(), args.as_object().unwrap());
        let plain = shell(json!({ "command": "sleep 20" }));

        assert_eq!(
            plain,
            shell(json!({ "command": "sleep 20", "timeout_s": 60 }))
        );
        assert_ne!(
            plain,
            shell(json!({ "command": "sleep 20", "outside_sandbox": true }))
        );
        assert_ne!(
            plain,
            shell(json!({ "command": "sleep 20", "background": true }))
        );
        assert_ne!(plain, shell(json!({ "command": "sleep 21" })));
        assert_ne!(
            call_digest(
                "mcp__x__run",
                json!({ "timeout_s": 1 }).as_object().unwrap()
            ),
            call_digest(
                "mcp__x__run",
                json!({ "timeout_s": 2 }).as_object().unwrap()
            ),
            "another tool's timeout is its own argument"
        );
    }
}
