//! Ordinary shell calls prepare once, select snapshot authority and cross the guarded launch boundary.

use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::admit::{Ran, STOPPING, intent_hash};
use super::shell::{Admission, LaunchApproval};
use super::{Session, SessionError, error_message};
use crate::frontend::EventKind;
use crate::record::{ErrorClass, ErrorInfo, JsonObject, Op, ToolStatus};
use crate::tools::command::{CommandBackend, CommandFailure};
use crate::tools::shell::request::ShellInput;
use crate::tools::{Stop, Stopped};
use std::time::Duration;

pub(super) mod display;

impl Session {
    /// Validates preparation and selects a snapshot rule or one bound yes/no answer.
    pub(super) async fn run_shell(
        &mut self,
        op: Op,
        backend: Arc<dyn CommandBackend>,
        args: JsonObject,
        call: ShellInput,
        cancel: &CancellationToken,
    ) -> Result<Ran, SessionError> {
        let preparation = Stop::new(cancel.clone(), Instant::now() + call.timeout());
        let (worker, prepared) = self
            .prepare_shell(backend, call, preparation, cancel)
            .await?;
        let result = async {
            if cancel.is_cancelled() {
                self.not_executed(op, None, STOPPING)?;
                return Ok(Err(Ran::Stopped));
            }
            let mut prepared = match prepared {
                Ok(prepared) => prepared,
                Err(error) => return self.shell_input_failure(op, &error).map(Err),
            };
            if prepared.script().is_some() {
                let Some(display) = self.decide_script(op, &prepared)? else {
                    return Ok(Err(Ran::Finished));
                };
                let hash = intent_hash("shell", &args, self.writer.worktree(), None, &[]);
                if let Err(settled) = self
                    .approve_shell(op, &hash, display, None, true, cancel)
                    .await?
                {
                    return Ok(Err(settled.into()));
                }
                return Ok(Ok((prepared, LaunchApproval::Yes)));
            }
            let (mandatory, allowed) =
                match self.decide_shell(op, prepared.command().facts().view())? {
                    Admission::Settled => return Ok(Err(Ran::Finished)),
                    Admission::Ask(mandatory) => (mandatory, None),
                    Admission::Allow(rule) => (None, Some(rule)),
                };
            let Some(display) = display::command_display(
                &self.redactor,
                prepared.command(),
                self.writer.worktree(),
                mandatory.is_some(),
            )?
            else {
                return self
                    .shell_preparation_failure(
                        op,
                        &CommandFailure::Preparation(
                            "The complete command approval display could not be shown safely."
                                .into(),
                        ),
                    )
                    .map(Err);
            };
            let approval = if let Some(reference) = allowed {
                let rule = self.selected_shell_rule(reference)?;
                let timeout = prepared
                    .command()
                    .timeout()
                    .min(Duration::from_secs(rule.timeout_s));
                if let Err(error) = prepared
                    .command_mut()
                    .configure_rule(&rule.env_pass, timeout)
                {
                    return self.shell_preparation_failure(op, &error).map(Err);
                }
                self.emit(EventKind::Change { op, display });
                LaunchApproval::Rule(reference)
            } else {
                let hash = intent_hash("shell", &args, self.writer.worktree(), None, &[]);
                if let Err(settled) = self
                    .approve_shell(
                        op,
                        &hash,
                        display,
                        Some(prepared.command().facts().view()),
                        mandatory.is_some(),
                        cancel,
                    )
                    .await?
                {
                    return Ok(Err(settled.into()));
                }
                LaunchApproval::Yes
            };
            Ok(Ok((prepared, approval)))
        }
        .await;
        match result {
            Ok(Ok((prepared, approval))) => {
                self.launch_shell(worker, prepared, op, args, cancel, approval)
                    .await
            }
            Ok(Err(ran)) => {
                worker.finish();
                Ok(ran)
            }
            Err(error) => {
                worker.finish();
                Err(error)
            }
        }
    }

    /// Settles a failure from metadata preparation without manufacturing a native account.
    pub(super) fn shell_preparation_failure(
        &mut self,
        op: Op,
        error: &CommandFailure,
    ) -> Result<Ran, SessionError> {
        if matches!(error, CommandFailure::Stopped(Stopped::Cancelled)) {
            self.not_executed(op, None, STOPPING)?;
            return Ok(Ran::Stopped);
        }
        let message = if matches!(error, CommandFailure::Stopped(Stopped::TimedOut)) {
            "Command timed out during preparation.".to_owned()
        } else {
            error_message(&self.redactor, &error.to_string())
        };
        self.settle(
            op,
            ToolStatus::Error,
            None,
            Some(ErrorInfo {
                class: ErrorClass::PreExecution,
                message: message.clone(),
            }),
            0,
            &message,
        )?;
        Ok(Ran::Finished)
    }
}
