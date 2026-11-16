//! Remote Git consent consumes current command restrictions and one fresh answer before a
//! synchronous continuation. Structured plan evidence and native execution remain caller invariants.

use tokio_util::sync::CancellationToken;

use super::admit::{STOPPING, intent_hash};
use super::shell::{EvaluationError, Verdict};
use super::{Session, SessionError};
use crate::permissions::{CommandView, MandatoryApproval};
use crate::record::{JsonObject, Op, PermissionMode, PolicyDenial, ToolStatus};
use crate::tools::command::{CommandFailure, PreparedCommand};

pub(super) mod display;

use display::RemoteDescription;

impl Session {
    /// Consumes fresh consent and current denials for one otherwise admissible remote Git call.
    ///
    /// The call must have passed origin/offering admission and schema validation. `remote` and
    /// `prepared` must come from the same successful bound plan, configuration audit and complete
    /// effective-URL query, with exact native execution words. Native platform and full-auto
    /// prerequisites come from the current invocation, never recorded policy fields.
    ///
    /// `admitted` may execute at most one operation after rechecking the same binding and original
    /// URLs and syncing its matching intent. It must reach native spawn without another policy
    /// publication. No reusable approval value is returned, and this method starts no process.
    ///
    /// # Errors
    /// Returns record, inbox, source-publication or continuation failures. Denials, cancellation
    /// and an unpresentable prompt settle without calling `admitted`.
    pub(super) async fn with_git_remote_consent(
        &mut self,
        op: Op,
        args: JsonObject,
        remote: RemoteDescription<'_>,
        prepared: Box<dyn PreparedCommand>,
        cancel: &CancellationToken,
        admitted: impl FnOnce(
            &mut Self,
            Box<dyn PreparedCommand>,
            JsonObject,
        ) -> Result<(), SessionError>,
    ) -> Result<(), SessionError> {
        self.drain_inbox(Some(cancel))?;
        self.wait_reload(cancel, true).await?;
        if cancel.is_cancelled() {
            self.not_executed(op, None, STOPPING)?;
            return Ok(());
        }
        if !self.check_git_remote(op, prepared.facts().view(), &remote, true)? {
            return Ok(());
        }
        let display = match remote.display(&self.redactor) {
            Ok(display) => display,
            Err(error) => {
                self.shell_preparation_failure(
                    op,
                    &CommandFailure::Preparation(error.to_string()),
                )?;
                return Ok(());
            }
        };
        let hash = intent_hash("git", &args, self.writer.worktree(), None, &[]);
        if self
            .approve_shell(op, &hash, display, None, true, cancel)
            .await?
            .is_err()
        {
            return Ok(());
        }
        self.drain_inbox(Some(cancel))?;
        self.wait_reload(cancel, true).await?;
        if cancel.is_cancelled() {
            self.not_executed(op, None, STOPPING)?;
            return Ok(());
        }
        if self.check_git_remote(op, prepared.facts().view(), &remote, false)? {
            admitted(self, prepared, args)?;
        }
        Ok(())
    }

    fn git_remote_verdict(
        &self,
        command: CommandView<'_>,
        remote: &RemoteDescription<'_>,
    ) -> Result<Verdict, EvaluationError> {
        if remote.carries_credential(&self.redactor) {
            return Ok(Verdict::Denied {
                cause: PolicyDenial::CredentialInArguments,
                rule: None,
                message: "The remote URL carries a credential and was refused.".into(),
            });
        }
        let verdict = self.command_verdict(command)?;
        if matches!(verdict, Verdict::Denied { .. }) {
            return Ok(verdict);
        }
        if self.snapshot.policy.mode == PermissionMode::ReadOnly
            || self.live.policy.mode == PermissionMode::ReadOnly
        {
            return Ok(Verdict::Denied {
                cause: PolicyDenial::Rule,
                rule: None,
                message: "Remote Git is unavailable in read-only mode.".into(),
            });
        }
        Ok(Verdict::Ask(Some(MandatoryApproval::Git)))
    }

    fn check_git_remote(
        &mut self,
        op: Op,
        command: CommandView<'_>,
        remote: &RemoteDescription<'_>,
        initial: bool,
    ) -> Result<bool, SessionError> {
        let verdict = match self.git_remote_verdict(command, remote) {
            Ok(verdict) => verdict,
            Err(error) => {
                self.shell_preparation_failure(
                    op,
                    &CommandFailure::Preparation(error.to_string()),
                )?;
                return Ok(false);
            }
        };
        if initial {
            self.record_command_decision(op, &verdict, false, None)?;
        }
        match verdict {
            Verdict::Ask(_) => Ok(true),
            Verdict::Denied { cause, message, .. } => {
                self.settle(
                    op,
                    ToolStatus::Denied,
                    Some(cause.into()),
                    None,
                    0,
                    &message,
                )?;
                Ok(false)
            }
        }
    }
}
