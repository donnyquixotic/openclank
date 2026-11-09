//! Observed source installation checks exact new bytes and immediately retires the old snapshot.

use super::{
    Observation, PendingFile, PrivateDirectory, PrivateFile, PrivateFileError, SourceSnapshot,
    SourceSnapshotError, SyncedPendingSourceSnapshot,
};
#[cfg(any(not(target_os = "linux"), test))]
use crate::filesystem::identity::outside::private_file::pending::replacement::ReplacedFile;
use crate::filesystem::identity::outside::private_file::pending::replacement::RetiredFile;
use crate::filesystem::identity::outside::source_snapshot::{check_absent, read_body};
use std::ffi::OsStr;
use std::fs::File;
#[cfg(any(not(target_os = "linux"), test))]
use std::sync::Arc;

impl SyncedPendingSourceSnapshot {
    /// Installs at the original target, without replacement for absence or with atomic replacement.
    ///
    /// The caller validates source semantics and the complete exclusive transaction separately.
    /// This consumes the target observation but neither advances a source set nor completes durability.
    pub(crate) fn install_observed(
        self,
        original: SourceSnapshot,
    ) -> Result<SourceSnapshot, SourceSnapshotError> {
        #[cfg(target_os = "linux")]
        {
            self.install_guarded(original, |_| Ok::<(), SourceSnapshotError>(()))
        }
        #[cfg(not(target_os = "linux"))]
        self.install_with_observation(
            original,
            PendingFile::install_new,
            PendingFile::install_replacing,
        )
    }

    #[cfg(any(not(target_os = "linux"), test))]
    fn install_with_observation(
        mut self,
        mut original: SourceSnapshot,
        create: impl FnOnce(PendingFile, &OsStr) -> Result<PrivateFile, PrivateFileError>,
        replace: impl FnOnce(PendingFile, PrivateFile) -> Result<ReplacedFile, PrivateFileError>,
    ) -> Result<SourceSnapshot, SourceSnapshotError> {
        self.0.recheck()?;
        original.recheck()?;
        let pending_parent = self.0.file.checked().parent();
        let pending_name = self.0.file.checked().name().to_owned();
        let (parent, name) = match &original.0 {
            Observation::Present { file, .. } => {
                (Arc::clone(file.parent()), file.name().to_owned())
            }
            Observation::Absent { parent, name } => (Arc::clone(parent), name.clone()),
        };
        if !Arc::ptr_eq(&parent, pending_parent) {
            return Err(SourceSnapshotError::Changed);
        }
        let (file, retired) = match original.0 {
            Observation::Present { file, bytes } => {
                let (installed, old) = replace(self.0.file, file)?.into_parts()?;
                (installed, Some((old, bytes)))
            }
            Observation::Absent { .. } => (create(self.0.file, &name)?, None),
        };
        file.require_location(&parent, &name)?;
        let mut installed = SourceSnapshot(Observation::Present {
            file,
            bytes: self.0.bytes,
        });
        installed.recheck()?;
        if let Some((old, bytes)) = retired {
            require_retired_bytes(&old, &bytes, read_body)?;
        }
        require_pending_absence(&parent, &pending_name)?;
        installed.recheck()?;
        Ok(installed)
    }
}

fn require_retired_bytes(
    file: &RetiredFile,
    expected: &[u8],
    read: impl FnOnce(&File) -> Result<Vec<u8>, SourceSnapshotError>,
) -> Result<(), SourceSnapshotError> {
    file.recheck()?;
    let bytes = read(file.file())?;
    file.recheck()?;
    if bytes != expected {
        return Err(SourceSnapshotError::Changed);
    }
    Ok(())
}

fn require_pending_absence(
    parent: &PrivateDirectory,
    name: &OsStr,
) -> Result<(), SourceSnapshotError> {
    check_absent(parent, || {
        parent
            .outside()
            .native
            .directory()
            .0
            .symlink_metadata(name)
            .map(|_| ())
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity::outside) mod source;
