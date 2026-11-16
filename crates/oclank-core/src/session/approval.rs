//! File-tool approvals bind a complete display to one intent hash. The engine
//! serves input and source reloads while waiting, and an answer may allow the
//! same for the rest of the session. Cancellation denies the call, quit leaves
//! it for recovery, and headless sessions deny immediately.

use std::convert::Infallible;
use std::path::PathBuf;
use std::pin::pin;
use std::task::Poll;

use tokio_util::sync::CancellationToken;

use super::commands::{Ending, Refusal};
use super::edit::Settled;
use super::inbox::Woke;
use super::{Session, SessionError};
use crate::frontend::PromptAnswer;
use crate::record::{
    Answer, ApprovalAnswered, ApprovalRequested, Command, ConfigSource, ContentHash, DenyReason,
    ForSession, InputSource, Op, PermissionMode, Policy, RecordBody, ToolStatus,
};

/// What the model is told when the user answers `no`.
const DENIED: &str = "The user denied this call.";

/// What the model is told when a headless session cannot ask.
const HEADLESS: &str = "Approval required; a headless session cannot ask. Use an interactive session, or --mode auto-edit if the loaded policy permits it.";

/// The approval prompt the running turn waits on.
pub(super) struct OpenPrompt {
    op: Op,
    for_session: Option<ForSession>,
    /// Set by the front-end's answer, which the waiting call takes.
    answer: Option<Answered>,
}

/// How the waiting call sees a prompt answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answered {
    Yes,
    ForSession,
    No,
    /// A turn cancel answered `no`; the remaining calls do not run.
    Cancelled,
}

impl Session {
    /// Asks the user to approve what `op` does, showing `display`, and
    /// records the answer; `for_session` is what a "yes, for the rest of this
    /// session" allows, when the prompt offers one. Returns `Ok` when the call
    /// may go on, and otherwise how it settled.
    pub(super) async fn approve(
        &mut self,
        op: Op,
        intent_hash: &ContentHash,
        display: String,
        for_session: Option<ForSession>,
        cancel: &CancellationToken,
    ) -> Result<Result<(), Settled>, SessionError> {
        self.append(RecordBody::ApprovalRequested(ApprovalRequested {
            op,
            intent_hash: intent_hash.clone(),
            display,
            for_session: for_session.clone(),
        }))?;
        let can_ask = self.ending == Ending::Interactive && self.inbox.is_some();
        let answered = if can_ask {
            match self
                .wait_for_answer(op, for_session.clone(), cancel)
                .await?
            {
                Some(answered) => answered,
                None => return Ok(Err(Settled::Unanswered)),
            }
        } else {
            Answered::No
        };
        let answer = match answered {
            Answered::Yes | Answered::ForSession => Answer::Yes,
            Answered::No | Answered::Cancelled => Answer::No,
        };
        self.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op,
            intent_hash: intent_hash.clone(),
            answer,
            rule: None,
        }))?;
        let settled = match answered {
            Answered::Yes => return Ok(Ok(())),
            Answered::ForSession => {
                match for_session {
                    Some(ForSession::Edits) => self.allow_edits()?,
                    Some(ForSession::Reads { directory }) => {
                        self.outside_reads.push(PathBuf::from(directory));
                    }
                    None => {}
                }
                return Ok(Ok(()));
            }
            Answered::No => Settled::Finished,
            Answered::Cancelled => Settled::Stopped,
        };
        let text = if can_ask { DENIED } else { HEADLESS };
        self.settle(
            op,
            ToolStatus::Denied,
            Some(DenyReason::User),
            None,
            0,
            text,
        )?;
        Ok(Err(settled))
    }

    /// Serves the front-end until the prompt for `op` is answered or the
    /// turn is cancelled; `None` when the session quits first, which leaves
    /// the prompt unanswered.
    async fn wait_for_answer(
        &mut self,
        op: Op,
        for_session: Option<ForSession>,
        cancel: &CancellationToken,
    ) -> Result<Option<Answered>, SessionError> {
        self.prompt = Some(OpenPrompt {
            op,
            for_session,
            answer: None,
        });
        let answered = loop {
            if let Some(answered) = self.prompt.as_ref().and_then(|prompt| prompt.answer) {
                break Some(answered);
            }
            // A quit cancels the turn too, so it is told apart first, whether
            // it came as a command or through the session's quit token.
            if self.quitting
                || self
                    .quit
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled)
            {
                break None;
            }
            if cancel.is_cancelled() {
                break Some(Answered::Cancelled);
            }
            let cancelled = pin!(cancel.cancelled());
            match self.woken(cancelled, |_| Poll::<Infallible>::Pending).await {
                Woke::Inbound(inbound) => self.handle(inbound, Some(cancel))?,
                Woke::Cancelled => {}
                Woke::Reload(complete) => self.complete_reload(*complete)?,
                Woke::Other(never) => match never {},
            }
        };
        self.prompt = None;
        Ok(answered)
    }

    /// Takes the front-end's `answer` to the prompt for `op`. An answer for
    /// another operation, a second answer, a session answer the prompt does
    /// not offer and an `always`, which a file tool never offers, are refused
    /// and leave the prompt as it was.
    pub(super) fn answer_prompt(
        &mut self,
        op: Op,
        answer: PromptAnswer,
    ) -> Result<(), SessionError> {
        if self.shell_prompt.is_some() {
            return self.refuse(
                Refusal::Answer,
                "a command answer requires its current menu generation",
            );
        }
        let offered = self
            .prompt
            .as_ref()
            .and_then(|prompt| prompt.for_session.as_ref());
        let answered = match (answer, offered) {
            (PromptAnswer::Yes, _) => Answered::Yes,
            (PromptAnswer::No, _) => Answered::No,
            (PromptAnswer::ForSession, Some(ForSession::Edits)) => match self.max_mode {
                PermissionMode::ReadOnly | PermissionMode::Ask => {
                    return self.refuse(
                        Refusal::Answer,
                        "allowing edits for the session exceeds the Project permission cap",
                    );
                }
                PermissionMode::AutoEdit | PermissionMode::FullAuto => Answered::ForSession,
            },
            (PromptAnswer::ForSession, Some(ForSession::Reads { .. })) => Answered::ForSession,
            (PromptAnswer::ForSession, None) => {
                return self.refuse(
                    Refusal::Answer,
                    "this prompt does not offer a session answer",
                );
            }
            (PromptAnswer::Always, _) => {
                return self.refuse(
                    Refusal::Answer,
                    "an always answer is not offered for a file tool",
                );
            }
        };
        match self.prompt.as_mut() {
            Some(prompt) if prompt.op == op && prompt.answer.is_none() => {
                prompt.answer = Some(answered);
                Ok(())
            }
            _ => self.refuse(
                Refusal::Answer,
                "no approval prompt is open for that operation",
            ),
        }
    }

    /// Allows edits for the rest of the session, as the third answer asks:
    /// the command and the relaxed policy are recorded and the policy is
    /// published at once, so it governs the running turn's later edits.
    fn allow_edits(&mut self) -> Result<(), SessionError> {
        self.append(RecordBody::Command(Command {
            name: "permissions".to_owned(),
            args: "auto-edit".to_owned(),
            source: InputSource::Tui,
        }))?;
        let policy = Policy {
            mode: PermissionMode::AutoEdit,
            lowered_from: None,
            source: ConfigSource::Command,
            from_answer: None,
            declined: None,
            ..(*self.live.policy).clone()
        };
        self.relaxed = Some(self.publish_policy(policy)?);
        Ok(())
    }
}
