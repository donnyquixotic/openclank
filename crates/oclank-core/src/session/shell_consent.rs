//! Command consent keeps a single durable request while transient generations bind command and rule-preview answers.

use super::commands::{Ending, Refusal};
use super::edit::Settled;
use super::grant::{TurnGrant, transaction::Outcome};
use super::inbox::Woke;
use super::{Session, SessionError};
use crate::frontend::{EventKind, ShellAnswer, ShellMenu, ShellPromptId};
use crate::permissions::{CommandView, CurrentDeny, command_proposal::Proposal};
use crate::record::{
    Answer, ApprovalAnswered, ApprovalRequested, ContentHash, DenyReason, Op, RecordBody,
    ToolStatus,
};
use std::convert::Infallible;
use std::pin::pin;
use std::task::Poll;
use tokio_util::sync::CancellationToken;

/// Which authority-changing answers one command menu permits.
#[derive(Clone, Copy)]
enum Offered {
    Command { always: bool },
    Rule,
}

/// The only command menu whose answer the engine currently accepts.
pub(super) struct OpenShellPrompt {
    id: ShellPromptId,
    offered: Offered,
    answer: Option<ShellAnswer>,
}

/// Why command consent settles as No before execution.
#[derive(Clone, Copy)]
enum Denial {
    User,
    Cancelled,
    Headless,
}

/// A menu answer, turn cancellation or session quit.
enum Reply {
    Answer(ShellAnswer),
    Cancelled,
    Quit,
}
/// The command or exact proposal awaiting the next menu.
enum Stage {
    Command,
    Rule(Proposal),
}

impl Session {
    /// Shows command consent and optionally the exact rule, without probing the store before acceptance.
    pub(super) async fn approve_shell(
        &mut self,
        op: Op,
        hash: &ContentHash,
        display: String,
        command: Option<CommandView<'_>>,
        mandatory: bool,
        cancel: &CancellationToken,
    ) -> Result<Result<(), Settled>, SessionError> {
        self.append(RecordBody::ApprovalRequested(ApprovalRequested {
            op,
            intent_hash: hash.clone(),
            display: display.clone(),
            for_session: None,
        }))?;
        let interactive = self.ending == Ending::Interactive && self.inbox.is_some();
        if !interactive {
            return self.deny_shell_consent(op, hash, Denial::Headless, mandatory);
        }
        let mut id = ShellPromptId::initial(op);
        let mut stage = Stage::Command;
        loop {
            let proposal = matches!(stage, Stage::Command)
                .then(|| self.shell_proposal(command))
                .flatten();
            let menu = match &stage {
                Stage::Command if id.generation == 0 => ShellMenu::Initial {
                    always: proposal.is_some(),
                },
                Stage::Command => ShellMenu::Command {
                    display: display.clone(),
                    always: proposal.is_some(),
                },
                Stage::Rule(proposal) => ShellMenu::Rule {
                    display: proposal.preview().to_owned(),
                },
            };
            match self.wait_shell_answer(id, menu, cancel).await? {
                Reply::Quit => return Ok(Err(Settled::Unanswered)),
                Reply::Cancelled => {
                    return self.deny_shell_consent(op, hash, Denial::Cancelled, mandatory);
                }
                Reply::Answer(ShellAnswer::No) => {
                    return self.deny_shell_consent(op, hash, Denial::User, mandatory);
                }
                Reply::Answer(ShellAnswer::Yes) => {
                    self.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
                        op,
                        intent_hash: hash.clone(),
                        answer: Answer::Yes,
                        rule: None,
                    }))?;
                    return Ok(Ok(()));
                }
                Reply::Answer(ShellAnswer::Always) => {
                    if let Some(proposal) = self.shell_proposal(command) {
                        stage = Stage::Rule(proposal);
                    } else {
                        self.refuse(
                            Refusal::Answer,
                            "the rule preview is no longer available under current permissions",
                        )?;
                    }
                }
                Reply::Answer(ShellAnswer::Back) => stage = Stage::Command,
                Reply::Answer(ShellAnswer::Accept) => {
                    let Stage::Rule(proposal) = stage else {
                        return Err(SessionError::PreparedCommandMismatch);
                    };
                    return self.accept_shell_rule(op, hash, proposal, cancel).await;
                }
            }
            id.generation = id
                .generation
                .checked_add(1)
                .ok_or(SessionError::ShellPromptsExhausted)?;
        }
    }

    /// Builds a current-policy-matching proposal without opening sources.
    fn shell_proposal(&self, command: Option<CommandView<'_>>) -> Option<Proposal> {
        let command = command?;
        self.reload.as_ref()?;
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
        Proposal::generate(
            &self.redactor,
            &self.snapshot.policy,
            &self.live.policy,
            command,
            &denies,
        )
        .ok()
    }

    /// Records consent before storage and retains only the returned exact turn grant.
    async fn accept_shell_rule(
        &mut self,
        op: Op,
        hash: &ContentHash,
        proposal: Proposal,
        cancel: &CancellationToken,
    ) -> Result<Result<(), Settled>, SessionError> {
        let answer = self.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op,
            intent_hash: hash.clone(),
            answer: Answer::Always,
            rule: Some(proposal.into_rule()),
        }))?;
        match self.commit_grant(answer, cancel).await? {
            Outcome::Held => Ok(Err(Settled::Stopped)),
            Outcome::Closed(closed) => {
                if closed.answer != answer {
                    return Err(SessionError::GrantAnswer(answer));
                }
                if closed.declined.is_none()
                    && let Some(reference) = closed.rule
                {
                    self.turn_grants.push(TurnGrant {
                        reference,
                        state: closed.state,
                    });
                }
                Ok(Ok(()))
            }
        }
    }

    /// Records No and settles the creating call before native execution.
    fn deny_shell_consent(
        &mut self,
        op: Op,
        hash: &ContentHash,
        denial: Denial,
        mandatory: bool,
    ) -> Result<Result<(), Settled>, SessionError> {
        self.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op,
            intent_hash: hash.clone(),
            answer: Answer::No,
            rule: None,
        }))?;
        let text = match denial {
            Denial::User | Denial::Cancelled => "The user denied this command.",
            Denial::Headless if mandatory => {
                "Approval required; a headless session cannot ask, and this kind of command asks every time."
            }
            Denial::Headless => {
                "Approval required; a headless session cannot ask. Add a rule for this command to run it headless."
            }
        };
        self.settle(
            op,
            ToolStatus::Denied,
            Some(DenyReason::User),
            None,
            0,
            text,
        )?;
        Ok(Err(if matches!(denial, Denial::Cancelled) {
            Settled::Stopped
        } else {
            Settled::Finished
        }))
    }

    /// Services input and publications while retaining one current menu identity.
    async fn wait_shell_answer(
        &mut self,
        id: ShellPromptId,
        menu: ShellMenu,
        cancel: &CancellationToken,
    ) -> Result<Reply, SessionError> {
        self.shell_prompt = Some(OpenShellPrompt {
            id,
            offered: match menu {
                ShellMenu::Initial { always } | ShellMenu::Command { always, .. } => {
                    Offered::Command { always }
                }
                ShellMenu::Rule { .. } => Offered::Rule,
            },
            answer: None,
        });
        self.emit(EventKind::ShellPrompt { id, menu });
        let result = loop {
            if let Some(answer) = self.shell_prompt.as_ref().and_then(|prompt| prompt.answer) {
                break Ok(Reply::Answer(answer));
            }
            if self.quitting
                || self
                    .quit
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled)
            {
                break Ok(Reply::Quit);
            }
            if cancel.is_cancelled() {
                break Ok(Reply::Cancelled);
            }
            let cancelled = pin!(cancel.cancelled());
            let result = match self.woken(cancelled, |_| Poll::<Infallible>::Pending).await {
                Woke::Inbound(inbound) => self.handle(inbound, Some(cancel)),
                Woke::Reload(complete) => self.complete_reload(*complete),
                Woke::Cancelled => Ok(()),
                Woke::Other(never) => match never {},
            };
            if let Err(error) = result {
                break Err(error);
            }
        };
        self.shell_prompt = None;
        result
    }

    /// Accepts only offered answers with the exact operation and generation.
    pub(super) fn answer_shell_prompt(
        &mut self,
        id: ShellPromptId,
        answer: ShellAnswer,
    ) -> Result<(), SessionError> {
        let Some(prompt) = self
            .shell_prompt
            .as_mut()
            .filter(|prompt| prompt.id == id && prompt.answer.is_none())
        else {
            return self.refuse(
                Refusal::Answer,
                "no command menu is open for that operation and stage",
            );
        };
        let offered = match (prompt.offered, answer) {
            (_, ShellAnswer::No)
            | (Offered::Command { .. }, ShellAnswer::Yes)
            | (Offered::Rule, ShellAnswer::Accept | ShellAnswer::Back) => true,
            (Offered::Command { always }, ShellAnswer::Always) => always,
            (Offered::Command { .. }, ShellAnswer::Accept | ShellAnswer::Back)
            | (Offered::Rule, ShellAnswer::Yes | ShellAnswer::Always) => false,
        };
        if !offered {
            return self.refuse(
                Refusal::Answer,
                "that answer is not offered by this command menu",
            );
        }
        prompt.answer = Some(answer);
        Ok(())
    }
}
