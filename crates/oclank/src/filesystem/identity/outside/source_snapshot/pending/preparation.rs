//! Pending body operations repeat the complete source owner at every original and direct-action cut.

use super::{
    PendingSourceSnapshot, PendingVerification, PrivateFile, SourceSnapshotError,
    SyncedPendingSourceSnapshot, read_body, require_bound, write_body,
};
use crate::filesystem::identity::outside::private_file::PrivateFileError;
use crate::filesystem::identity::outside::private_file::pending::PendingFile;
use crate::filesystem::identity::outside::scope::rules_lock::sources::replacement::ReplacementError;
use std::fs::File;
use std::io;

impl PendingSourceSnapshot {
    /// Writes bounded proposed bytes and seals them only after the original guarded exact readback.
    pub(in crate::filesystem::identity::outside) fn write_for_sources(
        file: PendingFile,
        bytes: Vec<u8>,
        guard: impl FnMut(PendingVerification<'_>) -> Result<(), ReplacementError>,
    ) -> Result<Self, ReplacementError> {
        Self::write_sources_with(file, bytes, guard, write_body)
    }

    fn write_sources_with(
        file: PendingFile,
        bytes: Vec<u8>,
        mut guard: impl FnMut(PendingVerification<'_>) -> Result<(), ReplacementError>,
        write: impl FnOnce(&PrivateFile, &[u8]) -> io::Result<()>,
    ) -> Result<Self, ReplacementError> {
        require_bound(&bytes)?;
        // Wrapper and direct-I/O cuts remain separate before the effect.
        guard(PendingVerification::Unmaterialized(file.checked()))?;
        guard(PendingVerification::Unmaterialized(file.checked()))?;
        write(file.checked(), &bytes).map_err(SourceSnapshotError::from)?;
        guard(PendingVerification::Materialized {
            file: file.checked(),
            bytes: &bytes,
        })?;
        require_readback(file.checked(), &bytes, &mut guard, read_body)?;
        Ok(Self { file, bytes })
    }

    /// Seals checked synchronization only after both original complete readbacks succeed.
    pub(in crate::filesystem::identity::outside) fn sync_for_sources(
        self,
        guard: impl FnMut(PendingVerification<'_>) -> Result<(), ReplacementError>,
    ) -> Result<SyncedPendingSourceSnapshot, ReplacementError> {
        self.sync_sources_with(guard, File::sync_all)
    }

    fn sync_sources_with(
        self,
        mut guard: impl FnMut(PendingVerification<'_>) -> Result<(), ReplacementError>,
        synchronize: impl FnOnce(&File) -> io::Result<()>,
    ) -> Result<SyncedPendingSourceSnapshot, ReplacementError> {
        let file = self.file.checked();
        require_readback(file, &self.bytes, &mut guard, read_body)?;
        // The direct sync and private-file wrapper each retain their own bracket.
        guard(self.verification())?;
        guard(self.verification())?;
        synchronize(file.file())
            .map_err(PrivateFileError::from)
            .map_err(SourceSnapshotError::from)?;
        guard(self.verification())?;
        guard(self.verification())?;
        require_readback(file, &self.bytes, &mut guard, read_body)?;
        Ok(SyncedPendingSourceSnapshot(self))
    }
}

fn require_readback(
    file: &PrivateFile,
    bytes: &[u8],
    guard: &mut impl FnMut(PendingVerification<'_>) -> Result<(), ReplacementError>,
    read: impl FnOnce(&File) -> Result<Vec<u8>, SourceSnapshotError>,
) -> Result<(), ReplacementError> {
    let pending = PendingVerification::Materialized { file, bytes };
    // The file wrapper and direct read each require their own complete bracket.
    guard(pending)?;
    guard(pending)?;
    let observed = read(file.file())?;
    guard(pending)?;
    guard(pending)?;
    if observed != bytes {
        return Err(SourceSnapshotError::Changed.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
