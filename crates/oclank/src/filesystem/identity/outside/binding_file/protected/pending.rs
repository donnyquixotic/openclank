//! Bounded pending bytes retain their original object through checked file sync and installation.

use std::ffi::OsStr;
use std::io::{self, Write};
use std::sync::Arc;

use super::{ProtectedBindingSnapshot, ProtectedSnapshotError, read_body, read_checked};
use crate::filesystem::identity::outside::binding_file::{
    BindingFileError, MAX_REPOSITORY_BINDING_BYTES,
};
use crate::filesystem::identity::outside::private::PrivateDirectory;
use crate::filesystem::identity::outside::private_file::pending::PendingFile;
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};

/// Original bounded bytes in an exclusively created private pending file.
pub(crate) struct PendingSnapshot {
    file: PendingFile,
    bytes: Vec<u8>,
}

/// A pending snapshot whose original checked file has completed synchronization.
pub(crate) struct SyncedPendingSnapshot(PendingSnapshot);

impl PendingSnapshot {
    /// Writes and retains bounded original bytes without parsing or granting authority.
    pub(crate) fn create_new(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
        bytes: Vec<u8>,
    ) -> Result<Self, ProtectedSnapshotError> {
        Self::create_with(parent, name, bytes, write_body)
    }

    fn create_with(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
        bytes: Vec<u8>,
        write: impl FnOnce(&PrivateFile, &[u8]) -> io::Result<()>,
    ) -> Result<Self, ProtectedSnapshotError> {
        if bytes.len() > MAX_REPOSITORY_BINDING_BYTES {
            return Err(BindingFileError::TooLarge.into());
        }
        let file = PendingFile::create_new(parent, name)?;
        Self::write_with(file, bytes, write)
    }

    /// Writes a fresh exclusive file after the caller rechecks its surrounding transaction.
    pub(crate) fn write_new(
        file: PendingFile,
        bytes: Vec<u8>,
    ) -> Result<Self, ProtectedSnapshotError> {
        Self::write_with(file, bytes, write_body)
    }

    fn write_with(
        file: PendingFile,
        bytes: Vec<u8>,
        write: impl FnOnce(&PrivateFile, &[u8]) -> io::Result<()>,
    ) -> Result<Self, ProtectedSnapshotError> {
        if bytes.len() > MAX_REPOSITORY_BINDING_BYTES {
            return Err(BindingFileError::TooLarge.into());
        }
        file.checked().recheck()?;
        write(file.checked(), &bytes).map_err(PrivateFileError::from)?;
        let mut selected = Self { file, bytes };
        selected.recheck()?;
        Ok(selected)
    }

    /// Requires successful checked-file synchronization before exposing installation.
    pub(crate) fn sync_file(self) -> Result<SyncedPendingSnapshot, ProtectedSnapshotError> {
        self.sync_with(PrivateFile::sync_all)
    }

    fn sync_with(
        mut self,
        synchronize: impl FnOnce(&PrivateFile) -> Result<(), PrivateFileError>,
    ) -> Result<SyncedPendingSnapshot, ProtectedSnapshotError> {
        self.recheck()?;
        synchronize(self.file.checked())?;
        self.recheck()?;
        Ok(SyncedPendingSnapshot(self))
    }

    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "Exclusive pending snapshot access serializes descriptor cursor rewinds"
    )]
    fn recheck(&mut self) -> Result<(), ProtectedSnapshotError> {
        if read_checked(self.file.checked(), read_body)? != self.bytes {
            return Err(ProtectedSnapshotError::Changed);
        }
        Ok(())
    }
}

impl SyncedPendingSnapshot {
    /// Installs the original synced object and bytes without replacing a destination.
    ///
    /// The caller rechecks its binding scope and establishes complete ancestor/lock durability.
    pub(crate) fn install_new(
        self,
        name: &OsStr,
    ) -> Result<ProtectedBindingSnapshot, ProtectedSnapshotError> {
        self.install_with(name, PendingFile::install_new)
    }

    fn install_with(
        mut self,
        name: &OsStr,
        install: impl FnOnce(PendingFile, &OsStr) -> Result<PrivateFile, PrivateFileError>,
    ) -> Result<ProtectedBindingSnapshot, ProtectedSnapshotError> {
        self.0.recheck()?;
        let file = install(self.0.file, name)?;
        let mut selected = ProtectedBindingSnapshot {
            file,
            bytes: self.0.bytes,
        };
        selected.recheck()?;
        Ok(selected)
    }
}

fn write_body(file: &PrivateFile, bytes: &[u8]) -> io::Result<()> {
    let mut writer = file.file();
    writer.write_all(bytes)
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
