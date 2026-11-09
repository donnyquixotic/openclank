//! Source pending snapshots seal bounded original bytes before no-replace installation.

#[cfg(target_os = "linux")]
use crate::filesystem::identity::outside::scope::rules_lock::sources::frame::PendingVerification;
use std::ffi::OsStr;
use std::io::{self, Write};
use std::sync::Arc;

use super::{
    MAX_SOURCE_BYTES, Observation, SourceSnapshot, SourceSnapshotError, read_body, read_checked,
};
use crate::filesystem::identity::outside::private::PrivateDirectory;
use crate::filesystem::identity::outside::private_file::pending::PendingFile;
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};

/// Original bounded source bytes in one exclusively created private pending file.
pub(crate) struct PendingSourceSnapshot {
    file: PendingFile,
    bytes: Vec<u8>,
}

/// The same original source pending object after successful checked file synchronization.
pub(crate) struct SyncedPendingSourceSnapshot(PendingSourceSnapshot);

impl PendingSourceSnapshot {
    /// Borrows the sealed original pending object and exact bytes for a complete source cut.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) fn verification(&self) -> PendingVerification<'_> {
        PendingVerification::Materialized {
            file: self.file.checked(),
            bytes: &self.bytes,
        }
    }

    /// Creates and writes bounded raw source bytes without parsing or granting authority.
    pub(crate) fn create_new(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
        bytes: Vec<u8>,
    ) -> Result<Self, SourceSnapshotError> {
        Self::create_with(parent, name, bytes, write_body)
    }

    fn create_with(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
        bytes: Vec<u8>,
        write: impl FnOnce(&PrivateFile, &[u8]) -> io::Result<()>,
    ) -> Result<Self, SourceSnapshotError> {
        require_bound(&bytes)?;
        Self::write_with(PendingFile::create_new(parent, name)?, bytes, write)
    }

    /// Writes a fresh pending file after its caller rechecks the complete source transaction.
    pub(crate) fn write_new(
        file: PendingFile,
        bytes: Vec<u8>,
    ) -> Result<Self, SourceSnapshotError> {
        Self::write_with(file, bytes, write_body)
    }

    fn write_with(
        file: PendingFile,
        bytes: Vec<u8>,
        write: impl FnOnce(&PrivateFile, &[u8]) -> io::Result<()>,
    ) -> Result<Self, SourceSnapshotError> {
        require_bound(&bytes)?;
        file.checked().recheck()?;
        write(file.checked(), &bytes)?;
        let mut selected = Self { file, bytes };
        selected.recheck()?;
        Ok(selected)
    }

    /// Seals the original pending object only after guarded file sync and exact readback.
    pub(crate) fn sync_file(self) -> Result<SyncedPendingSourceSnapshot, SourceSnapshotError> {
        self.sync_with(PrivateFile::sync_all)
    }

    fn sync_with(
        mut self,
        synchronize: impl FnOnce(&PrivateFile) -> Result<(), PrivateFileError>,
    ) -> Result<SyncedPendingSourceSnapshot, SourceSnapshotError> {
        self.recheck()?;
        synchronize(self.file.checked())?;
        self.recheck()?;
        Ok(SyncedPendingSourceSnapshot(self))
    }

    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "Exclusive pending snapshot access serializes descriptor cursor rewinds"
    )]
    fn recheck(&mut self) -> Result<(), SourceSnapshotError> {
        if read_checked(self.file.checked(), read_body)? != self.bytes {
            return Err(SourceSnapshotError::Changed);
        }
        Ok(())
    }
}

impl SyncedPendingSourceSnapshot {
    /// Borrows the synced original pending object and bytes without retaining a completed check.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) fn verification(&self) -> PendingVerification<'_> {
        self.0.verification()
    }

    /// Installs the same synced object and bytes at an absent name without replacing an entry.
    ///
    /// This does not advance a source set or provide complete transaction durability.
    pub(crate) fn install_new(self, name: &OsStr) -> Result<SourceSnapshot, SourceSnapshotError> {
        self.install_with(name, PendingFile::install_new)
    }

    fn install_with(
        mut self,
        name: &OsStr,
        install: impl FnOnce(PendingFile, &OsStr) -> Result<PrivateFile, PrivateFileError>,
    ) -> Result<SourceSnapshot, SourceSnapshotError> {
        self.0.recheck()?;
        let parent = Arc::clone(self.0.file.checked().parent());
        let file = install(self.0.file, name)?;
        file.require_location(&parent, name)?;
        let mut selected = SourceSnapshot(Observation::Present {
            file,
            bytes: self.0.bytes,
        });
        selected.recheck()?;
        Ok(selected)
    }
}

const fn require_bound(bytes: &[u8]) -> Result<(), SourceSnapshotError> {
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(SourceSnapshotError::TooLarge);
    }
    Ok(())
}

fn write_body(file: &PrivateFile, bytes: &[u8]) -> io::Result<()> {
    let mut writer = file.file();
    writer.write_all(bytes)
}

pub(in crate::filesystem::identity::outside) mod installation;

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(target_os = "linux")]
mod preparation;
