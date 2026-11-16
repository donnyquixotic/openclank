//! Answering the tool uses of a model output, in block order. A call the
//! assembler rejected is answered by its disposition, and one naming a tool
//! the turn did not offer as not offered, both before its arguments are
//! read; an offered call in a stopping turn is answered without running.
//! Only then are its arguments checked against the tool's schema, and a
//! valid call admitted.

use std::collections::BTreeSet;

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::admit::{Admitted, Ran, STOPPING};
use super::edit::AdmittedWrite;
use super::{Session, SessionError};
use crate::provider::{ContentBlock, Disposition, RejectReason, ToolSpec};
use crate::record::{
    DenyReason, ErrorClass, ErrorInfo, JsonObject, Op, Origin, PermissionMode, RecordBody, Seq,
    ToolCall, ToolStatus,
};
use crate::tools::command::CommandBackend;
use crate::tools::{FileTools, ReadTool, ShellCall, WriteTool};

/// The engine's name for the user's own `!command`, which a model can never
/// call.
const USER_SHELL: &str = "user_shell";

/// The tools this build can offer a model, by name, which tells a call
/// naming a tool left out of the turn from one naming no tool at all.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    names: BTreeSet<String>,
}

impl Registry {
    /// A registry of `names`; `user_shell` is never registered.
    pub fn new<I: IntoIterator<Item = String>>(names: I) -> Self {
        Self {
            names: names
                .into_iter()
                .filter(|name| name != USER_SHELL)
                .collect(),
        }
    }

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

/// `tools` with the file tools when `files` is set and the shell when `shell` is.
pub(super) fn registry(mut tools: Registry, files: bool, shell: bool) -> Registry {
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
    tools
}

/// What the model is told about a call the assembler rejected.
const fn rejected(reason: RejectReason) -> &'static str {
    match reason {
        RejectReason::Unparsed => "arguments were not valid JSON",
        RejectReason::Incomplete => "arguments were incomplete when the stream ended",
        RejectReason::Credential => "arguments contained a credential and were refused",
        RejectReason::Duplicate => "duplicate call",
    }
}

/// A tool a turn offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tool {
    Read(ReadTool),
    Write(WriteTool),
    Shell,
}

impl Tool {
    const fn name(self) -> &'static str {
        match self {
            Self::Read(tool) => tool.name(),
            Self::Write(tool) => tool.name(),
            Self::Shell => "shell",
        }
    }

    fn spec(self) -> ToolSpec {
        match self {
            Self::Read(tool) => tool.spec(),
            Self::Write(tool) => tool.spec(),
            Self::Shell => ShellCall::spec(),
        }
    }
}

/// The tools a turn offers, frozen with their definitions when it starts;
/// a turn that offers none has no offering.
pub(super) struct Offering {
    files: Option<Arc<FileTools>>,
    shell: Option<Arc<dyn CommandBackend>>,
    /// Never empty, by the UTF-8 bytes of their names.
    tools: Vec<Tool>,
    specs: Vec<ToolSpec>,
}

impl Offering {
    /// The tools `mode` offers, or `None` when there are none. Read-only
    /// offers no edit tool. The shell runs in the file tools' workspace, so
    /// it is offered only with them.
    pub(super) fn of(
        files: Option<&Arc<FileTools>>,
        shell: Option<&Arc<dyn CommandBackend>>,
        mode: PermissionMode,
    ) -> Option<Self> {
        let shell = shell.filter(|_| files.is_some());
        let reads = files.map(|_| ReadTool::ALL.map(Tool::Read));
        let writes = files
            .filter(|_| offers_edits(mode))
            .map(|_| WriteTool::ALL.map(Tool::Write));
        let mut tools: Vec<Tool> = reads.into_iter().flatten().collect();
        tools.extend(writes.into_iter().flatten());
        tools.extend(shell.map(|_| Tool::Shell));
        tools.sort_by_key(|tool| tool.name().as_bytes());
        (!tools.is_empty()).then(|| Self {
            files: files.cloned(),
            shell: shell.cloned(),
            specs: tools.iter().map(|tool| tool.spec()).collect(),
            tools,
        })
    }

    /// The offered names, in offering order.
    pub(super) fn names(&self) -> Vec<String> {
        self.tools
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect()
    }

    /// The definitions every request of the turn carries.
    pub(super) fn specs(&self) -> &[ToolSpec] {
        &self.specs
    }

    /// The offered tool named exactly `name`, with the backend it runs on.
    fn offered(&self, name: &str) -> Option<Offered> {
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
        }
    }
}

/// An offered tool and the backend that performs it.
enum Offered {
    Shell(Arc<dyn CommandBackend>, Arc<FileTools>),
    Read(ReadTool, Arc<FileTools>),
    Write(WriteTool, Arc<FileTools>),
}

/// Whether `mode` offers the edit tools.
const fn offers_edits(mode: PermissionMode) -> bool {
    match mode {
        PermissionMode::Ask | PermissionMode::AutoEdit | PermissionMode::FullAuto => true,
        PermissionMode::ReadOnly => false,
    }
}

/// The tool uses of one `model_output`, which a step answers.
pub(super) struct Called {
    /// The `model_output` record.
    pub(super) output: Seq,
    pub(super) uses: Vec<ToolUse>,
}

/// A tool use of a model output, as its call records it.
pub(super) struct ToolUse {
    /// The block's index in the output.
    index: u32,
    id: String,
    name: String,
    call: Call,
}

/// What a tool use carries besides its name: only a call that may still
/// run keeps a copy of its arguments.
enum Call {
    #[cfg(feature = "test-support")]
    ApprovedCommand(Arc<dyn CommandBackend>, JsonObject),
    /// The assembler rejected it; the display is the redacted copy of its
    /// arguments.
    Rejected(RejectReason, String),
    /// An executable call naming no tool the turn offers.
    NotOffered,
    /// An executable call of an offered tool in a turn already stopping.
    Stopping,
    /// An offered tool and the arguments the assembler validated.
    Offered(Offered, JsonObject),
}

/// The tool uses of `content`, in block order, as `offering` answers them;
/// in a `stopping` turn no call keeps its arguments.
pub(super) fn tool_uses(
    content: &[ContentBlock],
    offering: Option<&Offering>,
    stopping: bool,
) -> Vec<ToolUse> {
    content
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            ContentBlock::ToolUse {
                id,
                name,
                disposition,
                args,
                display,
            } => Some(ToolUse {
                index: u32::try_from(index).unwrap_or(u32::MAX),
                id: id.clone(),
                name: name.clone(),
                call: match (
                    disposition,
                    offering.and_then(|offering| offering.offered(name)),
                ) {
                    (Disposition::NotExecutable(reason), _) => {
                        Call::Rejected(*reason, display.clone().unwrap_or_default())
                    }
                    (Disposition::Executable, None) => Call::NotOffered,
                    (Disposition::Executable, Some(_)) if stopping => Call::Stopping,
                    (Disposition::Executable, Some(offered)) => {
                        Call::Offered(offered, args.clone())
                    }
                },
            }),
            _ => None,
        })
        .collect()
}

/// How a call is answered, decided before its arguments are read.
enum Route {
    Shell(Arc<dyn CommandBackend>, Arc<FileTools>, JsonObject),
    #[cfg(feature = "test-support")]
    ApprovedCommand(Arc<dyn CommandBackend>, JsonObject),
    Rejected(RejectReason),
    /// The text names the tool as unavailable this turn or as unknown.
    NotOffered(String),
    /// The turn is stopping, so the offered call does not run.
    Stopping,
    Read(ReadTool, Arc<FileTools>, JsonObject),
    Write(WriteTool, Arc<FileTools>, JsonObject),
}

impl Session {
    /// Records a call and answers it for every tool use `called` holds, in
    /// block order, and says whether a read stopped. In a `stopping` turn,
    /// once `cancel` fires, or after a read stopped, no further call runs.
    pub(super) async fn answer(
        &mut self,
        called: Called,
        stopping: bool,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let Called { output, uses } = called;
        let mut ran = Ran::Finished;
        for tool_use in uses {
            let op = self.writer.next_seq();
            let stopping = stopping || ran != Ran::Finished || cancel.is_cancelled();
            let (call, route) = self.route(op, output, tool_use, stopping);
            self.append(RecordBody::ToolCall(call))?;
            match route {
                Route::Shell(backend, files, args) => match ShellCall::validate(&args) {
                    Ok(call) => {
                        ran = self
                            .run_shell(op, backend, &files, args, call, cancel)
                            .await?;
                    }
                    Err(_) => self.invalid_arguments(op, "shell")?,
                },
                #[cfg(feature = "test-support")]
                Route::ApprovedCommand(backend, args) => {
                    ran = self
                        .test_approved_command(op, backend, args, cancel)
                        .await?;
                }
                Route::Rejected(reason) => {
                    self.not_executed(op, Some(DenyReason::Disposition), rejected(reason))?;
                }
                Route::NotOffered(text) => {
                    self.not_executed(op, Some(DenyReason::NotOffered), &text)?;
                }
                Route::Stopping => self.not_executed(op, None, STOPPING)?,
                Route::Read(tool, backend, args) => match tool.validate(&args) {
                    Ok(call) => {
                        let admitted = Admitted {
                            op,
                            tool,
                            args,
                            call,
                        };
                        ran = self.run_read(backend, admitted, cancel).await?;
                    }
                    Err(_) => self.invalid_arguments(op, tool.name())?,
                },
                Route::Write(tool, backend, args) => match tool.validate(&args) {
                    Ok(call) => {
                        let admitted = AdmittedWrite { op, args, call };
                        ran = self.run_write(backend, admitted, cancel).await?;
                    }
                    Err(_) => self.invalid_arguments(op, tool.name())?,
                },
            }
        }
        Ok(ran)
    }

    /// The call `tool_use` opens as `op`, and how it is answered.
    fn route(&self, op: Op, output: Seq, tool_use: ToolUse, stopping: bool) -> (ToolCall, Route) {
        let ToolUse {
            index,
            id,
            name,
            call,
        } = tool_use;
        let (args_display, route) = match call {
            #[cfg(feature = "test-support")]
            Call::ApprovedCommand(backend, args) => (
                String::new(),
                if stopping {
                    Route::Stopping
                } else {
                    Route::ApprovedCommand(backend, args)
                },
            ),
            Call::Rejected(reason, display) => (display, Route::Rejected(reason)),
            Call::NotOffered => (
                String::new(),
                Route::NotOffered(self.tools.not_offered(&name)),
            ),
            Call::Stopping => (String::new(), Route::Stopping),
            Call::Offered(..) if stopping => (String::new(), Route::Stopping),
            Call::Offered(Offered::Shell(backend, files), args) => {
                (String::new(), Route::Shell(backend, files, args))
            }
            Call::Offered(Offered::Read(tool, backend), args) => {
                (String::new(), Route::Read(tool, backend, args))
            }
            Call::Offered(Offered::Write(tool, backend), args) => {
                (String::new(), Route::Write(tool, backend, args))
            }
        };
        let call = ToolCall {
            op,
            call_id: id,
            tool: name,
            args_display,
            origin: Origin::Model { output, index },
        };
        (call, route)
    }

    /// Answers a call whose arguments fail its tool's schema, before any
    /// permission is decided.
    fn invalid_arguments(&mut self, op: Op, name: &str) -> Result<(), SessionError> {
        let text = format!("Invalid arguments for \"{name}\"; follow the tool's parameter schema.");
        let error = ErrorInfo {
            class: ErrorClass::PreExecution,
            message: text.clone(),
        };
        self.settle(op, ToolStatus::Error, None, Some(error), 0, &text)
    }
}

#[cfg(feature = "test-support")]
impl ToolUse {
    /// Constructs an explicitly approved fixture call, without changing production offering.
    pub(super) fn approved_fixture(
        index: u32,
        backend: Arc<dyn CommandBackend>,
        args: JsonObject,
    ) -> Self {
        Self {
            index,
            id: format!("fixture-{index}"),
            name: "shell".into(),
            call: Call::ApprovedCommand(backend, args),
        }
    }
}
