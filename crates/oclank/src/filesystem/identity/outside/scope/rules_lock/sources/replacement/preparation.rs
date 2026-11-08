//! Pending body operations retain all original source observations through checked sealing.

use super::{
    PendingFile, PendingSourceSnapshot, ReplacementError, SourceSet, SyncedPendingSourceSnapshot,
};

impl SourceSet<'_, '_, '_> {
    pub(super) fn write_pending(
        &mut self,
        pending: PendingFile,
        bytes: Vec<u8>,
    ) -> Result<PendingSourceSnapshot, ReplacementError> {
        PendingSourceSnapshot::write_for_sources(pending, bytes, |pending| {
            self.recheck_preparation(Some(pending))
                .map_err(ReplacementError::from)
        })
    }

    pub(super) fn sync_pending(
        &mut self,
        pending: PendingSourceSnapshot,
    ) -> Result<SyncedPendingSourceSnapshot, ReplacementError> {
        pending.sync_for_sources(|pending| {
            self.recheck_preparation(Some(pending))
                .map_err(ReplacementError::from)
        })
    }
}

#[cfg(test)]
mod tests;
