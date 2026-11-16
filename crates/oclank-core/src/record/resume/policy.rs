//! The policy a resumed session runs under, published once its operations
//! are settled.

use super::{ResumedSession, children};
use crate::record::{ConfigSource, LedgerOverflow, Policy, RecordBody, Seq, WriteError};

/// Why a resumed session's policy could not be published.
#[derive(Debug, thiserror::Error)]
pub enum PolicyPublicationError {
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
    /// Publishes the policy the resumed session runs under, then completes
    /// the delegates whose children are settled.
    ///
    /// Returns the policy's sequence.
    ///
    /// # Errors
    ///
    /// A write failure keeps what was written; recovery completes the rest.
    pub fn publish_policy(&mut self, mut policy: Policy) -> Result<Seq, PolicyPublicationError> {
        policy.source = ConfigSource::Resume;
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
