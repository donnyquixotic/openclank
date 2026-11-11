//! Legacy Git introduction uses normal rotation and keeps the recovered records and replay together.

use super::ResumedSession;
use crate::record::{GitDirectories, LedgerOverflow, Record, RecordBody, WriteError};

/// Why current Git identity could not be added to a legacy session.
#[derive(Debug, thiserror::Error)]
pub enum GitUpgradeError {
    /// A Header or successor disagrees with the original roots or supplied Git identity.
    #[error("the recorded scope does not permit this Git identity upgrade")]
    Mismatch,
    /// Fresh identity or rotation could not be written.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// The completed rotation could not be folded into replay.
    #[error(transparent)]
    Ledger(#[from] LedgerOverflow),
}

impl ResumedSession {
    /// All root records opened and appended during this recovery.
    #[must_use]
    pub const fn records(&self) -> &[Record] {
        self.session.records.as_slice()
    }

    /// Introduces currently validated Git identity through a normal segment rotation.
    ///
    /// The caller validates current discovery separately. Every recorded root must remain
    /// unchanged; an already identical Git identity needs no write. Rotation supplies no
    /// policy or historical admission evidence.
    ///
    /// # Errors
    ///
    /// Returns a mismatch before I/O for incompatible recorded roots or Git identity.
    /// Identity refusal leaves the writer usable; failed rotation damages it and requires
    /// reopening. A fold failure preserves the records already written.
    pub fn upgrade_git(&mut self, git: GitDirectories) -> Result<(), GitUpgradeError> {
        let Some(Record {
            body: RecordBody::Header(first),
            ..
        }) = self.session.records.first()
        else {
            return Err(GitUpgradeError::Mismatch);
        };
        let mut bound = false;
        for record in &self.session.records {
            let header = match &record.body {
                RecordBody::Header(header) => header,
                RecordBody::SegmentClosed(closed) => {
                    let RecordBody::Header(header) = &closed.next_header.body else {
                        return Err(GitUpgradeError::Mismatch);
                    };
                    header
                }
                _ => continue,
            };
            if header.repository != first.repository
                || header.worktree != first.worktree
                || header.git.as_ref().is_some_and(|known| known != &git)
            {
                return Err(GitUpgradeError::Mismatch);
            }
            bound |= header.git.is_some();
        }
        if !bound {
            self.session
                .records
                .extend(self.session.writer.rotate_with_git(git)?);
            self.refold()?;
        }
        Ok(())
    }
}
