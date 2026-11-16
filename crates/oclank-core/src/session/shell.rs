//! Admitting a `shell` call: the mode and the rules decide whether the
//! command runs, asks or is refused, and an approved command is launched.
//! When it asks, the prompt offers "always" with the rules that would let it
//! run from now on.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::admit::{Ran, intent_hash};
use super::approval::Offer;
use super::change_display::change_display;
use super::{Session, SessionError};
use crate::frontend::EventKind;
use crate::permissions::decide;
use crate::record::{Decision, DenyReason, JsonObject, Op, PolicyDenial, ToolStatus};
use crate::tools::command::CommandBackend;
use crate::tools::{FileTools, ShellCall};

impl Session {
    /// Decides and runs `call` in `files`' workspace, writing its decision,
    /// intent and outcome.
    pub(super) async fn run_shell(
        &mut self,
        op: Op,
        backend: Arc<dyn CommandBackend>,
        files: &FileTools,
        args: JsonObject,
        call: ShellCall,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let verdict = decide(call.command(), &self.context(files.workspace()));
        let denial = (verdict.decision == Decision::Deny).then_some(PolicyDenial::Rule);
        self.record_decision(op, verdict.decision, &verdict.reason, denial)?;
        let display = if verdict.decision == Decision::Ask && !verdict.reason.is_empty() {
            format!("$ {}\n{}", call.command(), verdict.reason)
        } else {
            format!("$ {}", call.command())
        };
        let display = change_display(&self.redactor, &display);
        match verdict.decision {
            Decision::Deny => {
                let reason = Some(DenyReason::Rule);
                self.settle(op, ToolStatus::Denied, reason, None, 0, &verdict.reason)?;
                return Ok(Ran::Finished);
            }
            Decision::Allow => self.emit(EventKind::Change { op, display }),
            Decision::Ask => {
                let offer = if verdict.always.is_empty() || self.rule_files.is_none() {
                    Offer::None
                } else {
                    Offer::Always(verdict.always)
                };
                let hash = intent_hash("shell", &args, self.writer.worktree(), None, &[]);
                if let Err(settled) = self.approve(op, &hash, display, offer, cancel).await? {
                    return Ok(settled.into());
                }
            }
        }
        self.launch_shell(op, backend, args, &call, cancel).await
    }
}
