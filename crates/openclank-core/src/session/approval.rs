//! Approval prompts show what a call will do and wait for the user's
//! answer, serving input meanwhile. An answer may allow the same for the
//! rest of the session; for a command, save the rules the prompt shows so
//! commands like it run from now on; or for a fetch, save its host.
//! Cancellation denies the call, a quit leaves it unanswered, which resume
//! records as not run, and a headless session denies at once.

use std::convert::Infallible;
use std::path::PathBuf;
use std::pin::pin;
use std::task::Poll;

use tokio_util::sync::CancellationToken;

use super::background::Lasting;
use super::commands::{Ending, Refusal};
use super::edit::Settled;
use super::inbox::Woke;
use super::{Session, SessionError};
use crate::frontend::PromptAnswer;
use crate::permissions::{Decision, MAX_ALWAYS_RULES, Rule};
use crate::record::{
    Answer, ApprovalAnswered, ApprovalRequested, DenyReason, ForSession, Op, PermissionMode,
    RecordBody, ToolStatus,
};

/// What the model is told when the user answers `no`.
const DENIED: &str = "The user denied this call.";

/// What the model is told when a headless session cannot ask.
const HEADLESS: &str = "Approval required; a headless session cannot ask. Use an interactive session, or a mode or a rule that allows this call.";

/// What a prompt offers beyond yes and no.
pub(super) enum Offer {
    None,
    ForSession(ForSession),
    /// The allow rules an "always" answer saves.
    Always(Vec<Rule>),
    /// The host an "always" answer lets `web_fetch` reach.
    AlwaysFetch(String),
}

/// The approval prompt the running turn waits on.
pub(super) struct OpenPrompt {
    op: Op,
    for_session: bool,
    always: bool,
    /// The host "always" saves, for a fetch; `None` when it saves rules.
    fetch_host: Option<String>,
    /// Set by the front-end's answer, which the waiting call takes.
    answer: Option<Answered>,
}

/// How the waiting call sees a prompt answer.
enum Answered {
    Yes,
    ForSession,
    /// With the rules to save, as the user left them.
    Always(Vec<Rule>),
    /// With the host to save.
    AlwaysFetch(String),
    No,
    /// A turn cancel answered `no`; the remaining calls do not run.
    Cancelled,
}

impl Session {
    /// Whether a question can reach you: in the interface, not in `exec`,
    /// which refuses whatever would ask.
    pub(super) fn can_ask(&self) -> bool {
        self.ending == Ending::Interactive && self.inbox.is_some()
    }

    /// Asks the user to approve what `op` does, showing `display`, and
    /// records the answer; a session that cannot ask tells the model `why`
    /// the call needed approval. Returns `Ok` when the call may go on, and
    /// otherwise how it settled.
    pub(super) async fn approve(
        &mut self,
        op: Op,
        display: String,
        why: &str,
        offer: Offer,
        outside_sandbox: bool,
        cancel: &CancellationToken,
    ) -> Result<Result<(), Settled>, SessionError> {
        let (for_session, proposed, fetch_host) = match offer {
            Offer::None => (None, Vec::new(), None),
            Offer::ForSession(scope) => (Some(scope), Vec::new(), None),
            Offer::Always(rules) => (None, rules.iter().map(ToString::to_string).collect(), None),
            Offer::AlwaysFetch(host) => (None, vec![host.clone()], Some(host)),
        };
        let always = !proposed.is_empty();
        self.append(RecordBody::ApprovalRequested(ApprovalRequested {
            op,
            display,
            for_session: for_session.clone(),
            always: proposed,
            outside_sandbox,
            reason: why.to_owned(),
            call: self.call,
        }))?;
        let can_ask = self.can_ask();
        let answered = if can_ask {
            let prompt = OpenPrompt {
                op,
                for_session: for_session.is_some(),
                always,
                fetch_host,
                answer: None,
            };
            match self.wait_for_answer(prompt, cancel).await? {
                Some(answered) => answered,
                None => return Ok(Err(Settled::Unanswered)),
            }
        } else {
            Answered::No
        };
        let (answer, always) = match &answered {
            Answered::Yes | Answered::ForSession => (Answer::Yes, Vec::new()),
            Answered::Always(rules) => (
                Answer::Always,
                rules.iter().map(ToString::to_string).collect(),
            ),
            Answered::AlwaysFetch(host) => (Answer::Always, vec![host.clone()]),
            Answered::No | Answered::Cancelled => (Answer::No, Vec::new()),
        };
        self.append(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op,
            answer,
            always,
        }))?;
        let settled = match answered {
            Answered::Yes => return Ok(Ok(())),
            Answered::ForSession => {
                match for_session {
                    Some(ForSession::Edits) => {
                        self.change_mode(PermissionMode::AutoEdit)?;
                        self.last(Lasting::Edits)?;
                    }
                    Some(ForSession::Reads { directory }) => {
                        self.last(Lasting::Read(PathBuf::from(directory)))?;
                    }
                    None => {}
                }
                return Ok(Ok(()));
            }
            Answered::Always(rules) => {
                self.save_rules(rules)?;
                return Ok(Ok(()));
            }
            Answered::AlwaysFetch(host) => {
                self.save_fetch(host)?;
                return Ok(Ok(()));
            }
            Answered::No => Settled::Finished,
            Answered::Cancelled => Settled::Stopped,
        };
        let text = match (can_ask, why) {
            (true, _) => DENIED.to_owned(),
            (false, "") => HEADLESS.to_owned(),
            (false, why) => format!("{HEADLESS} {why}"),
        };
        self.finish_call(
            op,
            ToolStatus::Denied,
            Some(DenyReason::User),
            None,
            0,
            &text,
        )?;
        Ok(Err(settled))
    }

    /// Saves `rules` to the project's rules file and applies them at once;
    /// a failure to save is reported, and the rules apply until the next turn
    /// reads the files again.
    fn save_rules(&mut self, rules: Vec<Rule>) -> Result<(), SessionError> {
        let saved = self.rule_files.as_ref().map(|files| files.save(&rules));
        self.last(Lasting::Rules(rules))?;
        match saved {
            Some(Err(error)) => {
                self.refuse(Refusal::Rules, &format!("The rule was not saved: {error}"))
            }
            Some(Ok(())) | None => Ok(()),
        }
    }

    /// Saves `host` for `web_fetch` as [`save_rules`](Self::save_rules)
    /// saves rules.
    fn save_fetch(&mut self, host: String) -> Result<(), SessionError> {
        let Some(files) = &self.rule_files else {
            return Ok(());
        };
        let saved = files.save_fetch(&host);
        let source = files.project().to_owned();
        self.last(Lasting::Host(host, source))?;
        match saved {
            Err(error) => self.refuse(Refusal::Rules, &format!("The host was not saved: {error}")),
            Ok(()) => Ok(()),
        }
    }

    /// Serves the front-end until `prompt` is answered or the turn is
    /// cancelled; `None` when the session quits first, which leaves the
    /// prompt unanswered.
    async fn wait_for_answer(
        &mut self,
        prompt: OpenPrompt,
        cancel: &CancellationToken,
    ) -> Result<Option<Answered>, SessionError> {
        self.prompt = Some(prompt);
        let answered = loop {
            if let Some(answered) = self.prompt.as_mut().and_then(|prompt| prompt.answer.take()) {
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
                Woke::Other(never) => match never {},
            }
        };
        self.prompt = None;
        Ok(answered)
    }

    /// Takes the front-end's `answer` to the prompt for `op`. An answer for
    /// another operation, a second answer, and an answer the prompt does not
    /// offer are refused and leave the prompt as it was.
    pub(super) fn answer_prompt(
        &mut self,
        op: Op,
        answer: PromptAnswer,
    ) -> Result<(), SessionError> {
        let Some(prompt) = self
            .prompt
            .as_mut()
            .filter(|prompt| prompt.op == op && prompt.answer.is_none())
        else {
            return self.refuse(
                Refusal::Answer,
                "no approval prompt is open for that operation",
            );
        };
        let answered = match answer {
            PromptAnswer::Yes => Answered::Yes,
            PromptAnswer::No => Answered::No,
            PromptAnswer::ForSession if prompt.for_session => Answered::ForSession,
            PromptAnswer::ForSession => {
                return self.refuse(Refusal::Answer, "this prompt does not offer that answer");
            }
        };
        prompt.answer = Some(answered);
        Ok(())
    }

    /// Takes yes to the prompt for `op`, with the allow rules `rules` lists
    /// to save, or for a fetch its host. Rules that are not plain words, more
    /// than [`MAX_ALWAYS_RULES`] of them, a fetch's answer naming another
    /// host, or a prompt that offers no "always" are refused and leave the
    /// prompt as it was.
    pub(super) fn answer_always(&mut self, op: Op, rules: &str) -> Result<(), SessionError> {
        let source = self
            .rule_files
            .as_ref()
            .map(|files| files.project().to_owned());
        let open = self
            .prompt
            .as_ref()
            .is_some_and(|prompt| prompt.op == op && prompt.answer.is_none() && prompt.always);
        let (true, Some(source)) = (open, source) else {
            return self.refuse(
                Refusal::Answer,
                "no prompt that offers always is open for that operation",
            );
        };
        if let Some(prompt) = self.prompt.as_mut()
            && let Some(host) = &prompt.fetch_host
        {
            if rules.trim() != host {
                return self.refuse(Refusal::Answer, "always for a fetch saves its own host");
            }
            prompt.answer = Some(Answered::AlwaysFetch(host.clone()));
            return Ok(());
        }
        let parsed = match Rule::parse_list(Decision::Allow, rules, &source) {
            Ok(parsed) if parsed.len() <= MAX_ALWAYS_RULES => parsed,
            Ok(_) => {
                return self.refuse(
                    Refusal::Answer,
                    &format!("always saves at most {MAX_ALWAYS_RULES} rules"),
                );
            }
            Err(error) => return self.refuse(Refusal::Answer, &error.to_string()),
        };
        if let Some(prompt) = self.prompt.as_mut() {
            prompt.answer = Some(Answered::Always(parsed));
        }
        Ok(())
    }
}
