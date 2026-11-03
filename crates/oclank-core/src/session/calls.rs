//! Answering the tool uses of a model output. A call the assembler rejected
//! is answered by its disposition; an executable one names a tool the turn
//! did not offer, since no turn offers one yet, and is answered as not
//! offered before anything else: no permission is decided, nothing is
//! prompted, and its arguments are never read.

use std::collections::BTreeSet;

use super::{Session, SessionError};
use crate::provider::{ContentBlock, Disposition, RejectReason};
use crate::record::{
    DenyReason, Origin, RecordBody, Seq, Spill, ToolCall, ToolOutcome, ToolStatus,
};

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

/// What the model is told about a call the assembler rejected.
const fn rejected(reason: RejectReason) -> &'static str {
    match reason {
        RejectReason::Unparsed => "arguments were not valid JSON",
        RejectReason::Incomplete => "arguments were incomplete when the stream ended",
        RejectReason::Credential => "arguments contained a credential and were refused",
        RejectReason::Duplicate => "duplicate call",
    }
}

/// A tool use of a model output, as its call records it.
pub(super) struct ToolUse {
    /// The block's index in the output.
    index: u32,
    id: String,
    name: String,
    /// Set for a call the assembler rejected.
    rejected: Option<RejectReason>,
    /// The redacted copy of a rejected call's arguments; empty for any
    /// other, whose arguments the answer never reads.
    display: String,
}

/// The tool uses of `content`, in block order.
pub(super) fn tool_uses(content: &[ContentBlock]) -> Vec<ToolUse> {
    content
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            ContentBlock::ToolUse {
                id,
                name,
                disposition,
                display,
                ..
            } => Some(ToolUse {
                index: u32::try_from(index).unwrap_or(u32::MAX),
                id: id.clone(),
                name: name.clone(),
                rejected: match disposition {
                    Disposition::Executable => None,
                    Disposition::NotExecutable(reason) => Some(*reason),
                },
                display: display.clone().unwrap_or_default(),
            }),
            _ => None,
        })
        .collect()
}

impl Session {
    /// Records a call and, in the same step, its outcome for every tool use
    /// of the `model_output` at `output`, in block order.
    pub(super) fn answer(&mut self, output: Seq, uses: Vec<ToolUse>) -> Result<(), SessionError> {
        for tool_use in uses {
            let (reason, result) = match tool_use.rejected {
                Some(reason) => (DenyReason::Disposition, rejected(reason).to_owned()),
                None => (
                    DenyReason::NotOffered,
                    self.tools.not_offered(&tool_use.name),
                ),
            };
            let op = self.writer.next_seq();
            self.append(RecordBody::ToolCall(ToolCall {
                op,
                call_id: tool_use.id,
                tool: tool_use.name,
                args_display: tool_use.display,
                origin: Origin::Model {
                    output,
                    index: tool_use.index,
                },
            }))?;
            self.append(RecordBody::ToolOutcome(ToolOutcome {
                op,
                status: ToolStatus::NotExecuted,
                reason: Some(reason),
                error: None,
                exit: None,
                duration_ms: 0,
                result: Spill::Inline(result),
                capture: None,
                touched: None,
                process: None,
                edit: None,
                envelope: None,
            }))?;
        }
        Ok(())
    }
}
