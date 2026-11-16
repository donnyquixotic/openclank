//! Command admission keeps snapshot allows behind independent current-source deny and path checks.

use std::num::TryFromIntError;

use super::{Session, SessionError, error_message};
use crate::permissions::{
    CommandAllow, CommandAllowError, CommandDecision, CommandView, CurrentDeny, MandatoryApproval,
    WorktreeCommandPatternError, command_allow_paths, command_decision, first_command_allow,
};
use crate::record::{
    Decision, ErrorClass, ErrorInfo, Op, PermissionDecided, PolicyDenial, RecordBody, RuleRef,
    ToolStatus,
};

/// Admission selects a snapshot rule, requests consent or settles before an intent.
pub(super) enum Admission {
    Allow(RuleRef),
    Ask(Option<MandatoryApproval>),
    Settled,
}

/// The initial source of this call's execution authority, retained through launch recheck.
#[derive(Clone, Copy)]
pub(super) enum LaunchApproval {
    Yes,
    Rule(RuleRef),
}

pub(super) enum Verdict {
    Ask(Option<MandatoryApproval>),
    Denied {
        cause: PolicyDenial,
        rule: Option<RuleRef>,
        message: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub(super) enum EvaluationError {
    #[error(transparent)]
    Pattern(#[from] WorktreeCommandPatternError),
    #[error("command rule index cannot be recorded")]
    RuleIndex(#[from] TryFromIntError),
    #[error(transparent)]
    Allow(#[from] CommandAllowError),
}

impl Session {
    /// Records the permission of a validated prepared command after the caller's inbox drain.
    ///
    /// Denials settle before an intent. Rules retain their exact snapshot reference, while asks
    /// retain mandatory-form classification. Both require the later serialized launch recheck.
    ///
    /// # Errors
    ///
    /// Returns a record-write failure. Evaluation failure settles as pre-execution error.
    pub(super) fn decide_shell(
        &mut self,
        op: Op,
        command: CommandView<'_>,
    ) -> Result<Admission, SessionError> {
        let evaluated = self.command_verdict(command).and_then(|verdict| {
            let allowed = if matches!(verdict, Verdict::Ask(None)) {
                match first_command_allow(
                    &self.redactor,
                    &self.snapshot.policy,
                    &self.live.policy,
                    command,
                    self.snapshot.commands.allows(),
                )? {
                    Some(row) => Some(RuleRef {
                        policy: self.snapshot.seq,
                        index: row.index,
                    }),
                    None => self.matching_turn_grant(command)?,
                }
            } else {
                None
            };
            Ok((verdict, allowed))
        });
        let (verdict, allowed) = match evaluated {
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
        self.record_command_decision(
            op,
            &verdict,
            super::shell_dispatch::display::runs_repository_code(command),
            allowed,
        )?;
        match (verdict, allowed) {
            (Verdict::Ask(_), Some(rule)) => Ok(Admission::Allow(rule)),
            (Verdict::Ask(mandatory), None) => Ok(Admission::Ask(mandatory)),
            (Verdict::Denied { cause, message, .. }, _) => {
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
        approval: LaunchApproval,
    ) -> Result<bool, SessionError> {
        let rule = match approval {
            LaunchApproval::Yes => None,
            LaunchApproval::Rule(reference) => Some(self.selected_shell_rule(reference)?),
        };
        let checked = self.command_verdict(command).and_then(|verdict| {
            if matches!(verdict, Verdict::Ask(_))
                && let Some(rule) = rule
                && !command_allow_paths(&self.redactor, &self.snapshot.policy, &self.live.policy, command, rule)?
            {
                return Ok(Verdict::Denied {
                    cause: PolicyDenial::ProtectedPath,
                    rule: None,
                    message: "Not run: a path this command names became protected after a rule allowed it. Run it again to be asked.".into(),
                });
            }
            Ok(verdict)
        });
        match checked {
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

    pub(super) fn command_verdict(
        &self,
        command: CommandView<'_>,
    ) -> Result<Verdict, EvaluationError> {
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

    /// Borrows the exact snapshot row recorded by the initial allow decision.
    pub(super) fn selected_shell_rule(
        &self,
        reference: RuleRef,
    ) -> Result<&CommandAllow, SessionError> {
        let state = self.shell_rule_state(reference)?;
        state
            .commands
            .allows()
            .iter()
            .find(|row| row.index == reference.index)
            .ok_or(SessionError::PreparedCommandMismatch)
    }

    /// Borrows only the snapshot or an accepted grant's owning companion.
    fn shell_rule_state(&self, reference: RuleRef) -> Result<&super::PolicyState, SessionError> {
        if reference.policy == self.snapshot.seq {
            return Ok(&self.snapshot);
        }
        self.turn_grants
            .iter()
            .find(|grant| grant.reference == reference)
            .map(|grant| &grant.state)
            .ok_or(SessionError::PreparedCommandMismatch)
    }

    /// Matches accepted grants in creation order after snapshot rules and independent denials.
    fn matching_turn_grant(
        &self,
        command: CommandView<'_>,
    ) -> Result<Option<RuleRef>, EvaluationError> {
        for grant in &self.turn_grants {
            let Some(row) = grant
                .state
                .commands
                .repository_allows()
                .iter()
                .find(|row| row.index == grant.reference.index)
            else {
                continue;
            };
            if first_command_allow(
                &self.redactor,
                &self.snapshot.policy,
                &self.live.policy,
                command,
                std::slice::from_ref(row),
            )?
            .is_some()
            {
                return Ok(Some(grant.reference));
            }
        }
        Ok(None)
    }

    /// Reads the selected policy's label for presentation only.
    fn command_allow_label(&self, reference: RuleRef) -> String {
        let index = reference.index;
        let name = usize::try_from(index)
            .ok()
            .and_then(|index| {
                self.shell_rule_state(reference)
                    .ok()?
                    .policy
                    .rules
                    .get(index)
            })
            .and_then(|row| row.0.get("name"))
            .and_then(serde_json::Value::as_str);
        error_message(
            &self.redactor,
            &name.map_or_else(
                || format!("Rule {index} allows this command."),
                |name| format!("Rule {name} allows this command."),
            ),
        )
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

    pub(super) fn record_command_decision(
        &mut self,
        op: Op,
        verdict: &Verdict,
        repository_code: bool,
        allowed: Option<RuleRef>,
    ) -> Result<(), SessionError> {
        let (decision, rule, deny_reason, reason) = match (verdict, allowed) {
            (Verdict::Ask(_), Some(rule)) => (
                Decision::Allow,
                Some(rule),
                None,
                self.command_allow_label(rule),
            ),
            (Verdict::Ask(mandatory), None) => (
                Decision::Ask,
                None,
                None,
                mandatory
                    .map_or(
                        if repository_code {
                            "Command runs repository code and asks."
                        } else {
                            "Command asks."
                        },
                        MandatoryApproval::reason,
                    )
                    .to_owned(),
            ),
            (
                Verdict::Denied {
                    cause,
                    rule,
                    message,
                },
                _,
            ) => (Decision::Deny, *rule, Some(*cause), message.clone()),
        };
        self.append(RecordBody::PermissionDecided(PermissionDecided {
            op,
            decision,
            rule: Some(rule),
            reason,
            deny_reason: Some(deny_reason),
            policy: self.snapshot.seq,
            live_policy: self.live_policy(),
        }))?;
        Ok(())
    }
}
