//! Preparation carries the original pending phase in each complete source-owner guard.

use super::{PendingFile, PendingVerification, ReplacementError, SourceSet, SourcesError};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::outside::private::PrivateDirectory;
use crate::filesystem::identity::outside::private_file::PrivateFileError;
use crate::filesystem::identity::outside::source_snapshot::SourceSnapshotError;
use std::ffi::OsStr;
use std::sync::Arc;

impl SourceSet<'_, '_, '_> {
    pub(super) fn create_pending(&mut self, name: &OsStr) -> Result<PendingFile, ReplacementError> {
        self.recheck_preparation(None)?;
        let parent = Arc::clone(&self.lock.directory);
        PendingFile::create_for_sources(&parent, name, |parent, pending| {
            self.recheck_creation(parent, pending)
                .map_err(|error| match error {
                    SourcesError::Pending(SourceSnapshotError::File(error)) => {
                        ReplacementError::File(error)
                    }
                    error => ReplacementError::Sources(error),
                })
        })
    }

    pub(super) fn recheck_preparation(
        &mut self,
        pending: Option<PendingVerification<'_>>,
    ) -> Result<(), SourcesError> {
        let mut originals = self.observations.take().ok_or(SourcesError::Invalidated)?;
        originals
            .verification_pending(self.lock, pending)?
            .recheck(VerificationControl::unbounded())?;
        self.observations = Some(originals);
        Ok(())
    }

    pub(super) fn preparation_access(&mut self) -> Result<super::RulesAccess, SourcesError> {
        self.recheck_preparation(None)?;
        Ok(self.lock.access)
    }

    fn recheck_creation(
        &mut self,
        parent: &PrivateDirectory,
        pending: Option<PendingVerification<'_>>,
    ) -> Result<(), SourcesError> {
        let mut originals = self.observations.take().ok_or(SourcesError::Invalidated)?;
        let mut owner = originals.verification_pending(self.lock, pending)?;
        if !std::ptr::eq(parent, owner.rules.directory()) {
            return Err(SourcesError::Pending(PrivateFileError::Changed.into()));
        }
        owner.recheck(VerificationControl::unbounded())?;
        self.observations = Some(originals);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
