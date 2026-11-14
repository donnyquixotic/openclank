//! Ordinary shell calls prepare once, ask once and cross the guarded native launch boundary.

use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::admit::{Ran, STOPPING, intent_hash};
use super::shell::Admission;
use super::{Session, SessionError, error_message};
use crate::record::{ErrorClass, ErrorInfo, JsonObject, Op, ToolStatus};
use crate::tools::command::{CommandBackend, CommandFailure};
use crate::tools::{ShellCall, Stop, Stopped};

pub(super) mod display;

impl Session {
    /// Validates native preparation and permission before requesting one bound yes/no answer.
    pub(super) async fn run_shell(
        &mut self,
        op: Op,
        backend: Arc<dyn CommandBackend>,
        args: JsonObject,
        call: ShellCall,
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
            let prepared = match prepared {
                Ok(prepared) => prepared,
                Err(error) => return self.shell_preparation_failure(op, &error).map(Err),
            };
            let mandatory = match self.decide_shell(op, prepared.facts().view())? {
                Admission::Settled => return Ok(Err(Ran::Finished)),
                Admission::Ask(mandatory) => mandatory,
            };
            let Some(display) = display::command_display(
                &self.redactor,
                &*prepared,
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
            let hash = intent_hash("shell", &args, self.writer.worktree(), None, &[]);
            if let Err(settled) = self
                .approve_shell(op, &hash, display, mandatory.is_some(), cancel)
                .await?
            {
                return Ok(Err(settled.into()));
            }
            Ok(Ok(prepared))
        }
        .await;
        match result {
            Ok(Ok(prepared)) => self.launch_shell(worker, prepared, op, args, cancel).await,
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
    fn shell_preparation_failure(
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
