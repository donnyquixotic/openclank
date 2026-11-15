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
use crate::tools::shell::request::ShellInput;
use crate::tools::{ReadBackend, ReadTool, WriteBackend, WriteTool};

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

    /// This registry with the read tools `backend` performs.
    pub(super) fn with_reads(mut self, backend: &dyn ReadBackend) -> Self {
        self.names.extend(
            ReadTool::ALL
                .into_iter()
                .filter(|tool| backend.implements(*tool))
                .map(|tool| tool.name().to_owned()),
        );
        self
    }

    /// This registry with the edit tools `backend` performs.
    pub(super) fn with_writes(mut self, backend: &dyn WriteBackend) -> Self {
        self.names.extend(
            WriteTool::ALL
                .into_iter()
                .filter(|tool| backend.implements(*tool))
                .map(|tool| tool.name().to_owned()),
        );
        self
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

/// `tools` with the operations the configured backends perform.
pub(super) fn registry(
    tools: Registry,
    reads: Option<&dyn ReadBackend>,
    writes: Option<&dyn WriteBackend>,
    shell: Option<&dyn CommandBackend>,
) -> Registry {
    let tools = match reads {
        Some(backend) => tools.with_reads(backend),
        None => tools,
    };
    let mut tools = match writes {
        Some(backend) => tools.with_writes(backend),
        None => tools,
    };
    if shell.is_some() {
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
            Self::Shell => ShellInput::spec(),
        }
    }
}

/// The tools a turn offers, frozen with their definitions when it starts;
/// a turn that offers none has no offering.
pub(super) struct Offering {
    reads: Option<Arc<dyn ReadBackend>>,
    writes: Option<Arc<dyn WriteBackend>>,
    shell: Option<Arc<dyn CommandBackend>>,
    /// Never empty, by the UTF-8 bytes of their names.
    tools: Vec<Tool>,
    specs: Vec<ToolSpec>,
}

impl Offering {
    /// The tools the backends perform that `mode` offers, or `None` when
    /// there are none. Read-only offers no edit tool, so no offered call is
    /// ever denied by its mode.
    pub(super) fn of(
        reads: Option<&Arc<dyn ReadBackend>>,
        writes: Option<&Arc<dyn WriteBackend>>,
        shell: Option<&Arc<dyn CommandBackend>>,
        mode: PermissionMode,
    ) -> Option<Self> {
        let shell =
            shell.filter(|_| matches!(mode, PermissionMode::Ask | PermissionMode::AutoEdit));
        let writes = writes.filter(|_| offers_edits(mode));
        let mut tools: Vec<Tool> = reads
            .into_iter()
            .flat_map(|backend| {
                ReadTool::ALL
                    .into_iter()
                    .filter(|tool| backend.implements(*tool))
                    .map(Tool::Read)
            })
            .chain(writes.into_iter().flat_map(|backend| {
                WriteTool::ALL
                    .into_iter()
                    .filter(|tool| backend.implements(*tool))
                    .map(Tool::Write)
            }))
            .collect();
        tools.extend(shell.map(|_| Tool::Shell));
        tools.sort_by_key(|tool| tool.name().as_bytes());
        (!tools.is_empty()).then(|| Self {
            reads: reads.cloned(),
            writes: writes.cloned(),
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
            Tool::Shell => self.shell.clone().map(Offered::Shell),
            Tool::Read(tool) => self
                .reads
                .clone()
                .map(|backend| Offered::Read(tool, backend)),
            Tool::Write(tool) => self
                .writes
                .clone()
                .map(|backend| Offered::Write(tool, backend)),
        }
    }
}

/// An offered tool and the backend that performs it.
enum Offered {
    Shell(Arc<dyn CommandBackend>),
    Read(ReadTool, Arc<dyn ReadBackend>),
    Write(WriteTool, Arc<dyn WriteBackend>),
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
    Shell(Arc<dyn CommandBackend>, JsonObject),
    #[cfg(feature = "test-support")]
    ApprovedCommand(Arc<dyn CommandBackend>, JsonObject),
    Rejected(RejectReason),
    /// The text names the tool as unavailable this turn or as unknown.
    NotOffered(String),
    /// The turn is stopping, so the offered call does not run.
    Stopping,
    Read(ReadTool, Arc<dyn ReadBackend>, JsonObject),
    Write(WriteTool, Arc<dyn WriteBackend>, JsonObject),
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
            let stopping =
                stopping || ran != Ran::Finished || self.grant_pending() || cancel.is_cancelled();
            let (call, route) = self.route(op, output, tool_use, stopping);
            self.append(RecordBody::ToolCall(call))?;
            match route {
                Route::Shell(backend, args) => match ShellInput::validate(&args) {
                    Ok(call) => {
                        ran = self.run_shell(op, backend, args, call, cancel).await?;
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
            Call::Offered(Offered::Shell(backend), args) => {
                (String::new(), Route::Shell(backend, args))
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
