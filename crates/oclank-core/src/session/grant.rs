//! A failed always transaction holds this process until a reopen settles it.

use super::admit::Ran;
use super::{MAX_ERROR_BYTES, Session, SessionError, error_message};
use crate::permissions::source_load::Activity;
use crate::record::{EngineError, RecordBody, Seq, has_unclosed};
use crate::redact::{bounded, screened_cut};

pub(in crate::session) mod transaction;

/// One exact Repository row compiled by this turn's own durable grant closure.
pub(super) struct TurnGrant {
    pub(super) reference: crate::record::RuleRef,
    pub(super) state: super::PolicyState,
}

impl Session {
    pub(super) fn grant_pending(&self) -> bool {
        self.failed_grant.is_some()
            || has_unclosed(&self.records, self.writer.session(), &self.records)
    }

    /// Holds a durable root always answer whose transaction could not finish.
    pub(super) fn fail_grant(&mut self, answer: Seq, cause: &str) -> Result<Ran, SessionError> {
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
        let op = answered.op;
        self.failed_grant = Some(answer);
        self.set_source_activity(Activity::Active);
        let cause = self.redactor.redact(cause);
        let cause = screened_cut(&self.redactor, &cause, bounded(&cause, MAX_ERROR_BYTES / 2));
        let message = error_message(
            &self.redactor,
            &format!(
                "The always rule could not be saved: {cause}. Quit and run oclank --resume {} to finish.",
                self.writer.session()
            ),
        );
        self.append(RecordBody::Error(EngineError {
            class: "grant".into(),
            message,
            op: Some(op),
        }))?;
        Ok(Ran::Stopped)
    }
}
