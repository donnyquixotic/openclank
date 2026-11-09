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
use super::{Session, SessionError};
use crate::provider::{ContentBlock, Disposition, RejectReason, ToolSpec};
use crate::record::{
    DenyReason, ErrorClass, ErrorInfo, JsonObject, Op, Origin, RecordBody, Seq, ToolCall,
    ToolStatus,
};
use crate::tools::{ReadBackend, ReadTool};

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

/// What the model is told about a call the assembler rejected.
const fn rejected(reason: RejectReason) -> &'static str {
    match reason {
        RejectReason::Unparsed => "arguments were not valid JSON",
        RejectReason::Incomplete => "arguments were incomplete when the stream ended",
        RejectReason::Credential => "arguments contained a credential and were refused",
        RejectReason::Duplicate => "duplicate call",
    }
}

/// The read tools a turn offers, frozen with their definitions when it
/// starts; a turn that offers none has no offering.
pub(super) struct Offering {
    backend: Arc<dyn ReadBackend>,
    /// Never empty, in offering order.
    tools: Vec<ReadTool>,
    specs: Vec<ToolSpec>,
}

impl Offering {
    /// The tools `backend` performs, or `None` when it performs none.
    pub(super) fn of(backend: &Arc<dyn ReadBackend>) -> Option<Self> {
        let tools: Vec<ReadTool> = ReadTool::ALL
            .into_iter()
            .filter(|tool| backend.implements(*tool))
            .collect();
        (!tools.is_empty()).then(|| Self {
            backend: Arc::clone(backend),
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

    /// The offered tool named exactly `name`.
    fn offered(&self, name: &str) -> Option<ReadTool> {
        self.tools.iter().copied().find(|tool| tool.name() == name)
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
    /// The assembler rejected it; the display is the redacted copy of its
    /// arguments.
    Rejected(RejectReason, String),
    /// An executable call naming no tool the turn offers.
    NotOffered,
    /// An executable call of an offered tool in a turn already stopping.
    Stopping,
    /// An offered tool and the arguments the assembler validated.
    Offered(ReadTool, JsonObject),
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
                    (Disposition::Executable, Some(tool)) => Call::Offered(tool, args.clone()),
                },
            }),
            _ => None,
        })
        .collect()
}

/// How a call is answered, decided before its arguments are read.
enum Route {
    Rejected(RejectReason),
    /// The text names the tool as unavailable this turn or as unknown.
    NotOffered(String),
    /// The turn is stopping, so the offered call does not run.
    Stopping,
    Offered(ReadTool, Arc<dyn ReadBackend>, JsonObject),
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
            let stopping = stopping || ran == Ran::Stopped || cancel.is_cancelled();
            let (call, route) = self.route(op, output, tool_use, stopping);
            self.append(RecordBody::ToolCall(call))?;
            match route {
                Route::Rejected(reason) => {
                    self.not_executed(op, Some(DenyReason::Disposition), rejected(reason))?;
                }
                Route::NotOffered(text) => {
                    self.not_executed(op, Some(DenyReason::NotOffered), &text)?;
                }
                Route::Stopping => self.not_executed(op, None, STOPPING)?,
                Route::Offered(tool, backend, args) => match tool.validate(&args) {
                    Ok(call) => {
                        let admitted = Admitted {
                            op,
                            tool,
                            args,
                            call,
                        };
                        ran = self.run_read(backend, admitted, cancel).await?;
                    }
                    Err(_) => self.invalid_arguments(op, tool)?,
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
        let backend = self
            .offering
            .as_ref()
            .map(|offering| Arc::clone(&offering.backend));
        let (args_display, route) = match (call, backend) {
            (Call::Rejected(reason, display), _) => (display, Route::Rejected(reason)),
            (Call::NotOffered, _) | (Call::Offered(..), None) => (
                String::new(),
                Route::NotOffered(self.tools.not_offered(&name)),
            ),
            (Call::Stopping, _) => (String::new(), Route::Stopping),
            (Call::Offered(..), Some(_)) if stopping => (String::new(), Route::Stopping),
            (Call::Offered(tool, args), Some(backend)) => {
                (String::new(), Route::Offered(tool, backend, args))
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
    fn invalid_arguments(&mut self, op: Op, tool: ReadTool) -> Result<(), SessionError> {
        let text = format!(
            "Invalid arguments for \"{}\"; follow the tool's parameter schema.",
            tool.name()
        );
        let error = ErrorInfo {
            class: ErrorClass::PreExecution,
            message: text.clone(),
        };
        self.settle(op, ToolStatus::Error, None, Some(error), 0, &text)
    }
}
