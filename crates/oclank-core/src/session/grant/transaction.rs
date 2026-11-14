//! One private coordinator syncs a pending root answer, owns storage and closes fresh source authority.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::super::inbox::Woke;
use super::super::{PolicyState, Session, SessionError};
use crate::permissions::source_load::{GrantRequest, StoreFuture};
use crate::record::{Answer, GrantDecline, RecordBody, Rule, RuleRef, Seq, Stored, has_unclosed};

/// A durable closure and its fresh companion, before any current-turn grant enrollment.
pub(in crate::session) struct Closed {
    pub(in crate::session) answer: Seq,
    pub(in crate::session) state: PolicyState,
    /// Only an equal Repository row from the closing source pass can seed a turn grant.
    pub(in crate::session) rule: Option<RuleRef>,
    pub(in crate::session) declined: Option<GrantDecline>,
}

/// A failure holds the session; closing metadata never authorizes dispatch by itself.
pub(in crate::session) enum Outcome {
    Closed(Closed),
    Held,
}

pub(in crate::session) struct Pending {
    pub(in crate::session) answer: Seq,
    pub(in crate::session) phase: Phase,
}

pub(in crate::session) enum Phase {
    Storing,
    Loading(Stored),
    Closed(Closed),
    Failed(String),
}

impl Pending {
    pub(in crate::session) fn fail(&mut self, cause: &str) {
        self.phase = Phase::Failed(cause.to_owned());
    }
}

impl Session {
    /// Completes an already-recorded root always answer; no source access precedes its sync.
    ///
    /// # Errors
    /// Rejects a missing/closed/non-always answer. Record failures stop the session; a native
    /// store/load/interaction failure leaves the answer pending and writes the grant hold.
    pub(in crate::session) async fn commit_grant(
        &mut self,
        answer: Seq,
        cancel: &CancellationToken,
    ) -> Result<Outcome, SessionError> {
        if self.failed_grant.is_some() {
            return Err(SessionError::GrantPending);
        }
        let rule = self.pending_grant_rule(answer)?;
        self.writer.sync_pending()?;
        if let Err(error) = self.wait_reload(cancel, true).await {
            return self.grant_error(answer, error);
        }
        if self.quitting {
            return self.hold_grant(answer, "rule activation was interrupted");
        }
        let Some(mut reload) = self.reload.take() else {
            return self.hold_grant(answer, "rule storage is unavailable");
        };
        if reload.transaction.is_some() {
            self.reload = Some(reload);
            return Err(SessionError::GrantAnswer(answer));
        }
        self.expire_source_comparison(&mut reload);
        let source = Arc::clone(&reload.source);
        reload.transaction = Some(Pending {
            answer,
            phase: Phase::Storing,
        });
        self.reload = Some(reload);
        let result = self
            .commit_grant_inner(
                answer,
                source.store(GrantRequest {
                    rule,
                    current: Arc::clone(&self.live.policy),
                }),
                cancel,
            )
            .await;
        let transaction = self.finish_grant_reload();
        if let Err(error) = result {
            return self.grant_error(answer, error);
        }
        match transaction.map(|transaction| transaction.phase) {
            Some(Phase::Closed(closed)) => Ok(Outcome::Closed(closed)),
            Some(Phase::Failed(cause)) => self.hold_grant(answer, &cause),
            Some(Phase::Storing | Phase::Loading(_)) | None => {
                self.hold_grant(answer, "rule activation was interrupted")
            }
        }
    }

    async fn commit_grant_inner(
        &mut self,
        answer: Seq,
        mut future: StoreFuture,
        cancel: &CancellationToken,
    ) -> Result<(), SessionError> {
        let stored = loop {
            match self.inbound_or(|cx| future.as_mut().poll(cx)).await {
                Woke::Inbound(inbound) => self.handle(inbound, Some(cancel))?,
                Woke::Reload(complete) => self.complete_reload(*complete)?,
                Woke::Cancelled => {}
                Woke::Other(result) => break result,
            }
        };
        self.start_grant_reload(answer, stored)?;
        self.wait_reload(cancel, true).await
    }

    fn pending_grant_rule(&self, answer: Seq) -> Result<Rule, SessionError> {
        let record = self
            .records
            .iter()
            .find(|record| record.seq == answer)
            .ok_or(SessionError::GrantAnswer(answer))?;
        if !has_unclosed(
            std::slice::from_ref(record),
            self.writer.session(),
            &self.records,
        ) {
            return Err(SessionError::GrantAnswer(answer));
        }
        let RecordBody::ApprovalAnswered(answered) = &record.body else {
            return Err(SessionError::GrantAnswer(answer));
        };
        if answered.answer != Answer::Always {
            return Err(SessionError::GrantAnswer(answer));
        }
        answered
            .rule
            .clone()
            .ok_or(SessionError::GrantAnswer(answer))
    }

    fn grant_error(&mut self, answer: Seq, error: SessionError) -> Result<Outcome, SessionError> {
        if matches!(error, SessionError::Write(_)) {
            return Err(error);
        }
        self.hold_grant(answer, &error.to_string())
    }

    fn hold_grant(&mut self, answer: Seq, cause: &str) -> Result<Outcome, SessionError> {
        self.fail_grant(answer, cause)?;
        Ok(Outcome::Held)
    }
}
