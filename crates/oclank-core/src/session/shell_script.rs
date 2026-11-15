//! Shell text always requires fresh consent after complete preview and the same held-fact recheck at launch.

use std::fmt::Write as _;

use super::admit::Ran;
use super::shell_prepared::{PreparationFailure, PreparedShell};
use super::{Session, SessionError, error_message};
use crate::permissions::{CommandDecision, CurrentDeny, command_decision};
use crate::record::{
    Decision, MAX_INLINE_BYTES, Op, PermissionDecided, PolicyDenial, RecordBody, RuleRef,
    ToolStatus,
};
use crate::redact::presentation_withheld;
use crate::tools::command::CommandFailure;
use crate::tools::shell::input::ScriptInputError;
use crate::tools::shell::screening::ScriptRefusal;

impl Session {
    /// Records a fresh-answer decision only after its entire script preview can be shown.
    pub(super) fn decide_script(
        &mut self,
        op: Op,
        prepared: &PreparedShell,
    ) -> Result<Option<String>, SessionError> {
        match self.script_display(prepared) {
            Ok(display) => {
                self.append(RecordBody::PermissionDecided(PermissionDecided {
                    op,
                    decision: Decision::Ask,
                    rule: Some(None),
                    reason: "Shell text asks every invocation; Always is unavailable.".into(),
                    deny_reason: Some(None),
                    policy: self.snapshot.seq,
                    live_policy: self.live_policy(),
                }))?;
                Ok(Some(display))
            }
            Err(error) => {
                self.script_refusal(op, &error, true)?;
                Ok(None)
            }
        }
    }

    /// Performs no publication or native lookup; the caller immediately syncs intent and spawns.
    pub(super) fn recheck_script(
        &mut self,
        op: Op,
        prepared: &PreparedShell,
    ) -> Result<bool, SessionError> {
        match self.script_display(prepared) {
            Ok(_) => Ok(true),
            Err(error) => {
                self.script_refusal(op, &error, false)?;
                Ok(false)
            }
        }
    }

    /// Screens the complete held preview together with the actual interpreter and worktree.
    fn script_display(&self, prepared: &PreparedShell) -> Result<String, ScriptRefusal> {
        let command = prepared.command();
        let facts = command.facts();
        if facts
            .values
            .iter()
            .any(|value| self.redactor.finds_credential_bytes(value))
        {
            return Err(ScriptRefusal::Credential);
        }
        let script = prepared.script().ok_or(ScriptRefusal::Metadata)?;
        let mut display = script.review(&self.redactor, &self.live.policy, &self.live.commands)?;
        self.screen_script_interpreter(prepared)?;
        let quote = |value: &str| serde_json::to_string(value).map_err(|_| ScriptRefusal::Preview);
        write!(
            display,
            "\nshell interpreter: lookup {}; canonical {}\nin: {}",
            quote(command.lookup())?,
            quote(facts.canonical)?,
            quote(self.writer.worktree())?
        )
        .map_err(|_| ScriptRefusal::Preview)?;
        if display.len() > MAX_INLINE_BYTES
            || presentation_withheld(&self.redactor, &display)
            || serde_json::to_vec(&display)
                .map_err(|_| ScriptRefusal::Preview)?
                .len()
                .saturating_sub(2)
                > MAX_INLINE_BYTES
        {
            return Err(ScriptRefusal::Preview);
        }
        Ok(display)
    }

    /// Applies only denial rows to the actual execution wrapper, retaining mandatory fresh consent.
    fn screen_script_interpreter(&self, prepared: &PreparedShell) -> Result<(), ScriptRefusal> {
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
            prepared.command().facts().view(),
            &denies,
        )?;
        if matches!(decision, CommandDecision::Ask(_)) {
            Ok(())
        } else {
            Err(ScriptRefusal::Interpreter(decision))
        }
    }

    /// Keeps credential denials distinct from unsupported syntax and metadata preparation errors.
    pub(super) fn shell_input_failure(
        &mut self,
        op: Op,
        error: &PreparationFailure,
    ) -> Result<Ran, SessionError> {
        match error {
            PreparationFailure::Command(error) => self.shell_preparation_failure(op, error),
            PreparationFailure::Script(error) => self.script_refusal(op, error, true),
            PreparationFailure::Input(ScriptInputError::Credential) => {
                self.script_refusal(op, &ScriptRefusal::Credential, true)
            }
            PreparationFailure::Input(error) => {
                self.shell_preparation_failure(op, &CommandFailure::Preparation(error.to_string()))
            }
        }
    }

    /// Settles typed script refusals without creating intent or execution records.
    fn script_refusal(
        &mut self,
        op: Op,
        error: &ScriptRefusal,
        initial: bool,
    ) -> Result<Ran, SessionError> {
        let denial = match error {
            ScriptRefusal::Credential => Some((PolicyDenial::CredentialInArguments, None)),
            ScriptRefusal::SecretRedirection { .. } => Some((PolicyDenial::SecretExclusion, None)),
            ScriptRefusal::OutsideRedirection { .. } => Some((PolicyDenial::ProtectedPath, None)),
            ScriptRefusal::Command { decision, .. } | ScriptRefusal::Interpreter(decision) => {
                match decision {
                    CommandDecision::Credential => {
                        Some((PolicyDenial::CredentialInArguments, None))
                    }
                    CommandDecision::SecretExclusion => Some((PolicyDenial::SecretExclusion, None)),
                    CommandDecision::Floor(hit) => Some((
                        PolicyDenial::Rule,
                        Some(
                            u32::try_from(hit.index())
                                .map_err(|_| SessionError::PreparedCommandMismatch)?,
                        ),
                    )),
                    CommandDecision::UserDeny(index) => Some((PolicyDenial::Rule, Some(*index))),
                    CommandDecision::Ask(_) => None,
                }
            }
            ScriptRefusal::Stopped(stopped) => {
                return self.shell_preparation_failure(op, &CommandFailure::Stopped(*stopped));
            }
            ScriptRefusal::Literal
            | ScriptRefusal::Mode
            | ScriptRefusal::Metadata
            | ScriptRefusal::Pattern(_)
            | ScriptRefusal::Preview => None,
        };
        let Some((cause, index)) = denial else {
            return self
                .shell_preparation_failure(op, &CommandFailure::Preparation(error.to_string()));
        };
        let message = if let ScriptRefusal::OutsideRedirection { index } = error {
            format!(
                "Script redirection {} is outside the worktree or /dev/null; no session temp directory is available.",
                index + 1
            )
        } else {
            error_message(&self.redactor, &error.to_string())
        };
        if initial {
            self.append(RecordBody::PermissionDecided(PermissionDecided {
                op,
                decision: Decision::Deny,
                rule: Some(index.map(|index| RuleRef {
                    policy: self.live.seq,
                    index,
                })),
                reason: message.clone(),
                deny_reason: Some(Some(cause)),
                policy: self.snapshot.seq,
                live_policy: self.live_policy(),
            }))?;
        }
        self.settle(
            op,
            ToolStatus::Denied,
            Some(cause.into()),
            None,
            0,
            &message,
        )?;
        Ok(Ran::Finished)
    }
}
