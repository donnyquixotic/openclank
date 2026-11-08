//! Trusted durability keeps the complete original source owner around every file and ancestor sync.

use super::super::frame::SourceVerification;
use super::super::{SourceSet, SourcesError};
use super::rules::ParentTarget;
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::{NativeDirectory, control::VerificationControl};
use crate::filesystem::identity::outside::private_file::PrivateFileError;
use std::fs::File;
use std::io;

impl SourceSet<'_, '_, '_> {
    pub(super) fn sync_trusted_with(
        &mut self,
        control: VerificationControl<'_>,
        mut file_sync: impl FnMut(&File) -> io::Result<()>,
        mut directory_sync: impl FnMut(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<(), SourcesError> {
        let mut originals = self.observations.take().ok_or(SourcesError::Invalidated)?;
        let mut sources = originals.verification(self.lock)?;
        sources.recheck(control)?;
        for index in 0..3 {
            sources.sync_trusted(index, control, &mut file_sync, &mut directory_sync)?;
            sources.recheck(control)?;
        }
        originals.sync_rules(self.lock, control)?;
        originals.recheck_controlled(self.lock, control)?;
        self.observations = Some(originals);
        Ok(())
    }
}

impl SourceVerification<'_> {
    fn sync_trusted(
        &mut self,
        index: usize,
        control: VerificationControl<'_>,
        file_sync: &mut impl FnMut(&File) -> io::Result<()>,
        directory_sync: &mut impl FnMut(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<(), SourcesError> {
        self.recheck(control)?;
        let (kind, source) = self.trusted[index];
        if let Some(file) = source.original_file() {
            self.recheck(control)?;
            control
                .query(|| file_sync(file.file()))
                .map_err(|error| SourcesError::Trusted {
                    kind,
                    source: match error {
                        IdentityError::Io(error) => PrivateFileError::Io(error),
                        error => PrivateFileError::Identity(error),
                    }
                    .into(),
                })?;
            self.recheck(control)?;
        }
        self.recheck(control)?;
        self.sync_parents(ParentTarget::Trusted(index), control, directory_sync)?;
        self.recheck(control)
    }
}

#[cfg(test)]
mod tests;
