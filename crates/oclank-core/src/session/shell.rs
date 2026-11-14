//! Command admission records current-source denials and asks before approval or execution.

use std::num::TryFromIntError;

use super::{Session, SessionError, error_message};
use crate::permissions::{
    CommandDecision, CommandView, CurrentDeny, MandatoryApproval, WorktreeCommandPatternError,
    command_decision,
};
use crate::record::{
    Decision, ErrorClass, ErrorInfo, Op, PermissionDecided, PolicyDenial, RecordBody, RuleRef,
    ToolStatus,
};

/// Only an ask continues to approval; every other result has its pre-intent outcome.
pub(super) enum Admission {
    Ask(Option<MandatoryApproval>),
    Settled,
}

enum Verdict {
    Ask(Option<MandatoryApproval>),
    Denied {
        cause: PolicyDenial,
        rule: Option<RuleRef>,
        message: String,
    },
}

#[derive(Debug, thiserror::Error)]
enum EvaluationError {
    #[error(transparent)]
    Pattern(#[from] WorktreeCommandPatternError),
    #[error("command rule index cannot be recorded")]
    RuleIndex(#[from] TryFromIntError),
}

impl Session {
    /// Records the permission of a validated prepared command after the caller's inbox drain.
    ///
    /// Denials settle before an intent. An ask retains its mandatory-form classification for
    /// the approval stage; the caller must still recheck at its later launch boundary.
    ///
    /// # Errors
    ///
    /// Returns a record-write failure. Evaluation failure settles as pre-execution error.
    pub(super) fn decide_shell(
        &mut self,
        op: Op,
        command: CommandView<'_>,
    ) -> Result<Admission, SessionError> {
        let verdict = match self.shell_verdict(command) {
            Ok(verdict) => verdict,
            Err(error) => {
                let message = error_message(&self.redactor, &error.to_string());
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
                return Ok(Admission::Settled);
            }
        };
        self.record_shell_decision(
            op,
            &verdict,
            super::shell_dispatch::display::runs_repository_code(command),
        )?;
        match verdict {
            Verdict::Ask(mandatory) => Ok(Admission::Ask(mandatory)),
            Verdict::Denied { cause, message, .. } => {
                self.settle(
                    op,
                    ToolStatus::Denied,
                    Some(cause.into()),
                    None,
                    0,
                    &message,
                )?;
                Ok(Admission::Settled)
            }
        }
    }

    /// Rechecks current denials on the same facts without recording another decision.
    pub(super) fn recheck_shell(
        &mut self,
        op: Op,
        command: CommandView<'_>,
    ) -> Result<bool, SessionError> {
        match self.shell_verdict(command) {
            Ok(Verdict::Ask(_)) => Ok(true),
            Ok(Verdict::Denied { cause, message, .. }) => {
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
            Err(error) => {
                let message = error_message(&self.redactor, &error.to_string());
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
                Ok(false)
            }
        }
    }

    fn shell_verdict(&self, command: CommandView<'_>) -> Result<Verdict, EvaluationError> {
        let denies = self
            .live
            .commands
            .denies()
            .iter()
            .map(|row| CurrentDeny {
                index: row.index,
                selector: row.selector.as_ref(),
                subcommands: &row.subcommands,
                any_arg: row.any_arg.as_deref(),
            })
            .collect::<Vec<_>>();
        let decision = command_decision(
            &self.redactor,
            &self.snapshot.policy,
            &self.live.policy,
            command,
            &denies,
        )?;
        let (cause, index, message) = match decision {
            CommandDecision::Ask(mandatory) => return Ok(Verdict::Ask(mandatory)),
            CommandDecision::Credential => (
                PolicyDenial::CredentialInArguments,
                None,
                "The command carries a credential and was refused.".to_owned(),
            ),
            CommandDecision::SecretExclusion => (
                PolicyDenial::SecretExclusion,
                None,
                "The command names a secret exclusion and was refused.".to_owned(),
            ),
            CommandDecision::Floor(hit) => (
                PolicyDenial::Rule,
                Some(u32::try_from(hit.index())?),
                format!("Built-in rule {} denies this command.", hit.id()),
            ),
            CommandDecision::UserDeny(index) => (
                PolicyDenial::Rule,
                Some(index),
                self.command_rule_label(index),
            ),
        };
        Ok(Verdict::Denied {
            cause,
            rule: index.map(|index| RuleRef {
                policy: self.live.seq,
                index,
            }),
            message: error_message(&self.redactor, &message),
        })
    }

    /// Reads only a presentation label; matching uses the current compiled companion.
    fn command_rule_label(&self, index: u32) -> String {
        let name = usize::try_from(index)
            .ok()
            .and_then(|index| self.live.policy.deny_rules.get(index))
            .and_then(|row| row.0.get("name"))
            .and_then(serde_json::Value::as_str);
        name.map_or_else(
            || format!("Rule {index} denies this command."),
            |name| format!("Rule {name} denies this command."),
        )
    }

    fn record_shell_decision(
        &mut self,
        op: Op,
        verdict: &Verdict,
        repository_code: bool,
    ) -> Result<(), SessionError> {
        let (decision, rule, deny_reason, reason) = match verdict {
            Verdict::Ask(mandatory) => (
                Decision::Ask,
                None,
                None,
                mandatory.map_or(
                    if repository_code {
                        "Command runs repository code and asks."
                    } else {
                        "Command asks."
                    },
                    MandatoryApproval::reason,
                ),
            ),
            Verdict::Denied {
                cause,
                rule,
                message,
            } => (Decision::Deny, *rule, Some(*cause), message.as_str()),
        };
        self.append(RecordBody::PermissionDecided(PermissionDecided {
            op,
            decision,
            rule: Some(rule),
            reason: reason.to_owned(),
            deny_reason: Some(deny_reason),
            policy: self.snapshot.seq,
            live_policy: self.live_policy(),
        }))?;
        Ok(())
    }
}
