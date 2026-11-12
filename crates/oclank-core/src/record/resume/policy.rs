//! Resume publishes fresh policy closures and their child copies before continuation can proceed.

use std::collections::BTreeSet;

use super::{ResumedSession, children};
use crate::record::{ConfigSource, LedgerOverflow, Policy, RecordBody, Seq, WriteError};

/// Why a fresh resume policy could not finish its durable publication.
#[derive(Debug, thiserror::Error)]
pub enum PolicyPublicationError {
    /// A failed grant store still needs recovery; no new policy is written.
    #[error("pending grants prevent fresh policy publication")]
    PendingGrants,
    /// Writes before this failure remain valid and a later resume finishes them.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// The completed records could not be folded into replay.
    #[error(transparent)]
    Ledger(#[from] LedgerOverflow),
}

impl From<children::CompletionError> for PolicyPublicationError {
    fn from(error: children::CompletionError) -> Self {
        match error {
            children::CompletionError::Write(error) => Self::Write(error),
            children::CompletionError::Ledger(error) => Self::Ledger(error),
        }
    }
}

impl ResumedSession {
    /// Publishes a freshly validated policy, closes stored grants and completes eligible delegates.
    ///
    /// The caller loads and acknowledges current sources separately. Each missing root grant
    /// closure and its child copy precede the final resume policy. That policy is written even
    /// when its effective fields are unchanged. Delegate outcomes follow durable copies and
    /// remain blocked by reconciliation or unclosed answers.
    ///
    /// Returns the final resume policy's sequence. Cause fields come from this completion;
    /// all policy settings, including mode-lowering history, come from the candidate.
    ///
    /// # Errors
    ///
    /// Pending grants or an oversized candidate refuse before policy writes. A write failure
    /// preserves its durable prefix; no call may continue until recovery completes publication.
    /// A successful operation refolds replay from every root record written.
    pub fn publish_policy(&mut self, mut policy: Policy) -> Result<Seq, PolicyPublicationError> {
        if !self.pending_grants.is_empty() {
            return Err(PolicyPublicationError::PendingGrants);
        }
        policy.validate_size().map_err(WriteError::from)?;
        policy.source = ConfigSource::Resume;
        policy.from_answer = None;
        policy.declined = None;
        let mut closed: BTreeSet<_> = self
            .session
            .records
            .iter()
            .filter_map(|record| match &record.body {
                RecordBody::Policy(policy) => policy
                    .from_answer
                    .map(|answer| (answer.session, answer.seq)),
                _ => None,
            })
            .collect();
        for grant in &self.grants {
            if closed.insert((grant.answer.session, grant.answer.seq)) {
                self.session.append(RecordBody::Policy(Policy {
                    source: ConfigSource::AlwaysAnswer,
                    from_answer: Some(grant.answer),
                    declined: grant.declined,
                    ..policy.clone()
                }))?;
            }
        }
        for child in self.children.values_mut() {
            children::copy_closures(&mut child.session, &self.session.records)?;
        }
        let seq = self.session.append(RecordBody::Policy(policy))?;
        let mut settled = Vec::new();
        for (id, child) in &mut self.children {
            let listed = self.reconcile.iter().any(|entry| entry.session == *id);
            if child.settle_if_clean(&mut self.session, listed)? {
                self.automatic_closures += 1;
                settled.push(*id);
            }
        }
        for id in settled {
            self.children.remove(&id);
        }
        self.refold()?;
        Ok(seq)
    }
}
