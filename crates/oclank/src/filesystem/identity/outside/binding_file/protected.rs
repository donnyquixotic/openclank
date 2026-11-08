//! Protected association snapshots retain bounded original bytes through checked durability.

use std::ffi::OsStr;
use std::fs::File;
use std::sync::Arc;

use super::{BindingFileError, read_bytes};
use crate::filesystem::identity::outside::private::{PrivateDirectory, PrivateError};
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};

/// Why a protected association snapshot cannot retain its original evidence.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ProtectedSnapshotError {
    #[error(transparent)]
    File(#[from] PrivateFileError),
    #[error(transparent)]
    Directory(#[from] PrivateError),
    #[error(transparent)]
    Read(#[from] BindingFileError),
    #[error("original association bytes changed")]
    Changed,
}

/// Bounded original bytes tied to a checked private file, without binding authority.
pub(crate) struct ProtectedBindingSnapshot {
    file: PrivateFile,
    bytes: Vec<u8>,
}

impl ProtectedBindingSnapshot {
    /// Reads private original bytes without parsing or activating their binding.
    pub(crate) fn open(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
    ) -> Result<Self, ProtectedSnapshotError> {
        let file = PrivateFile::open(parent, name)?;
        let bytes = read_checked(&file, read_body)?;
        let mut selected = Self { file, bytes };
        selected.recheck()?;
        Ok(selected)
    }

    /// Borrows the original bytes; schema, key, tuple and lock validation remain required.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Borrows original evidence for the enclosing association's exclusive verification cut.
    #[cfg(target_os = "linux")]
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "Exclusive snapshot access serializes descriptor cursor rewinds during enclosing verification"
    )]
    pub(in crate::filesystem::identity::outside) fn original_parts(
        &mut self,
    ) -> (&PrivateFile, &[u8]) {
        (&self.file, &self.bytes)
    }

    /// Requires the original namespace proof and exact final name while retaining original bytes.
    pub(crate) fn require_location(
        &mut self,
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
    ) -> Result<(), ProtectedSnapshotError> {
        self.recheck()?;
        self.file.require_location(parent, name)?;
        self.recheck()
    }

    /// Rechecks native protection and exact bounded original bytes together.
    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "Exclusive snapshot access serializes descriptor cursor rewinds during validation"
    )]
    pub(crate) fn recheck(&mut self) -> Result<(), ProtectedSnapshotError> {
        #[cfg(target_os = "linux")]
        {
            self.file.parent().verify_association_bytes(
                &self.file,
                &self.bytes,
                crate::filesystem::identity::native::control::VerificationControl::unbounded(),
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            if read_checked(&self.file, read_body)? != self.bytes {
                return Err(ProtectedSnapshotError::Changed);
            }
            Ok(())
        }
    }

    /// Synchronizes the checked file and its complete directory-ancestor chain.
    ///
    /// The caller holds the binding lock and validates the complete binding before publication.
    pub(crate) fn sync_durable(&mut self) -> Result<(), ProtectedSnapshotError> {
        self.sync_with(PrivateFile::sync_all, PrivateDirectory::sync_ancestors)
    }

    fn sync_with(
        &mut self,
        synchronize_file: impl FnOnce(&PrivateFile) -> Result<(), PrivateFileError>,
        synchronize_parents: impl FnOnce(&PrivateDirectory) -> Result<(), PrivateError>,
    ) -> Result<(), ProtectedSnapshotError> {
        self.recheck()?;
        synchronize_file(&self.file)?;
        self.recheck()?;
        synchronize_parents(self.file.parent())?;
        self.recheck()
    }
}

fn read_checked(
    file: &PrivateFile,
    read: impl FnOnce(&File) -> Result<Vec<u8>, BindingFileError>,
) -> Result<Vec<u8>, ProtectedSnapshotError> {
    file.recheck()?;
    let bytes = read(file.file())?;
    file.recheck()?;
    Ok(bytes)
}

fn read_body(file: &File) -> Result<Vec<u8>, BindingFileError> {
    let mut borrowed = file;
    read_bytes(&mut borrowed)
}

pub(crate) mod pending;

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, target_os = "macos"))]
mod unsupported;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity::outside) mod frame;
