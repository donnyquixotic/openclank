//! Source-owned installation adds direct-action brackets while retaining the original local recipe.

use super::{
    Observation, PendingFile, PrivateDirectory, PrivateFile, RetiredFile, SourceSnapshot,
    SourceSnapshotError, SyncedPendingSourceSnapshot, read_body, require_pending_absence,
    require_retired_bytes,
};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::outside::private_file::pending::transition::InstallationFiles;
use crate::filesystem::identity::outside::scope::rules_lock::sources::frame::PendingVerification;
use crate::filesystem::identity::outside::source_snapshot::frame::SourceObservation;
use std::ffi::OsStr;
use std::sync::Arc;

/// Original file facts for one complete source cut on either side of the exact native transition.
#[derive(Clone, Copy)]
pub(in crate::filesystem::identity::outside) enum InstallationObservation<'files> {
    Before {
        original: SourceObservation<'files>,
        pending: PendingVerification<'files>,
    },
    After {
        installed: &'files PrivateFile,
        bytes: &'files [u8],
        retired: Option<(&'files RetiredFile, &'files [u8])>,
        parent: &'files PrivateDirectory,
        pending_name: &'files OsStr,
    },
}

impl SyncedPendingSourceSnapshot {
    /// Installs the original descriptors with complete-source brackets around original recipe I/O.
    pub(in crate::filesystem::identity::outside) fn install_guarded<
        E: From<SourceSnapshotError> + From<super::PrivateFileError>,
    >(
        mut self,
        mut original: SourceSnapshot,
        mut guard: impl FnMut(InstallationObservation<'_>) -> Result<(), E>,
    ) -> Result<SourceSnapshot, E> {
        guard(InstallationObservation::Before {
            original: original.observation(),
            pending: self.0.verification(),
        })?;
        self.0.recheck()?;
        guard(InstallationObservation::Before {
            original: original.observation(),
            pending: self.0.verification(),
        })?;
        if original.bytes().is_some() {
            guard(InstallationObservation::Before {
                original: original.observation(),
                pending: self.0.verification(),
            })?;
        }
        original.recheck()?;
        if original.bytes().is_some() {
            guard(InstallationObservation::Before {
                original: original.observation(),
                pending: self.0.verification(),
            })?;
        }
        let pending_parent = self.0.file.checked().parent();
        let pending_name = self.0.file.checked().name().to_owned();
        let (parent, name) = match &original.0 {
            Observation::Present { file, .. } => {
                (Arc::clone(file.parent()), file.name().to_owned())
            }
            Observation::Absent { parent, name } => (Arc::clone(parent), name.clone()),
        };
        if !Arc::ptr_eq(&parent, pending_parent) {
            return Err(SourceSnapshotError::Changed.into());
        }
        let super::super::PendingSourceSnapshot {
            file: pending,
            bytes,
        } = self.0;
        let (file, retired) = install_files(
            pending,
            &bytes,
            original.0,
            &parent,
            &name,
            &pending_name,
            &mut guard,
        )?;
        file.require_location(&parent, &name)?;
        let retired_ref = retired
            .as_ref()
            .map(|(file, bytes)| (file, bytes.as_slice()));
        let mut after = || {
            guard(InstallationObservation::After {
                installed: &file,
                bytes: &bytes,
                retired: retired_ref,
                parent: &parent,
                pending_name: &pending_name,
            })
        };
        after()?;
        file.parent()
            .verify_source_bytes(&file, &bytes, VerificationControl::unbounded())?;
        after()?;
        if let Some((old, old_bytes)) = &retired {
            after()?;
            require_retired_bytes(old, old_bytes, read_body)?;
            after()?;
        }
        require_pending_absence(&parent, &pending_name)?;
        after()?;
        file.parent()
            .verify_source_bytes(&file, &bytes, VerificationControl::unbounded())?;
        after()?;
        Ok(SourceSnapshot(Observation::Present { file, bytes }))
    }
}

type InstalledFiles = (PrivateFile, Option<(RetiredFile, Vec<u8>)>);

fn install_files<E: From<SourceSnapshotError> + From<super::PrivateFileError>>(
    pending: PendingFile,
    bytes: &[u8],
    original: Observation,
    parent: &Arc<PrivateDirectory>,
    name: &OsStr,
    pending_name: &OsStr,
    guard: &mut impl FnMut(InstallationObservation<'_>) -> Result<(), E>,
) -> Result<InstalledFiles, E> {
    match original {
        Observation::Present {
            file,
            bytes: old_bytes,
        } => {
            let replaced = pending.replace_guarded(file, |files: InstallationFiles<'_>| {
                guard(installation_observation(
                    files,
                    bytes,
                    Some(&old_bytes),
                    parent,
                    name,
                    pending_name,
                )?)
            })?;
            let (installed, retired) = replaced.into_parts()?;
            Ok((installed, Some((retired, old_bytes))))
        }
        Observation::Absent { .. } => {
            let installed = pending.install_new_guarded(name, |files: InstallationFiles<'_>| {
                guard(installation_observation(
                    files,
                    bytes,
                    None,
                    parent,
                    name,
                    pending_name,
                )?)
            })?;
            Ok((installed, None))
        }
    }
}

fn installation_observation<'files>(
    files: InstallationFiles<'files>,
    bytes: &'files [u8],
    old_bytes: Option<&'files [u8]>,
    parent: &'files PrivateDirectory,
    name: &'files OsStr,
    pending_name: &'files OsStr,
) -> Result<InstallationObservation<'files>, SourceSnapshotError> {
    match (files, old_bytes) {
        (
            InstallationFiles::Before {
                pending,
                original: Some(original),
            },
            Some(old_bytes),
        ) => Ok(InstallationObservation::Before {
            original: SourceObservation::Present {
                file: original,
                bytes: old_bytes,
            },
            pending: PendingVerification::Materialized {
                file: pending,
                bytes,
            },
        }),
        (
            InstallationFiles::Before {
                pending,
                original: None,
            },
            None,
        ) => Ok(InstallationObservation::Before {
            original: SourceObservation::Absent { parent, name },
            pending: PendingVerification::Materialized {
                file: pending,
                bytes,
            },
        }),
        (InstallationFiles::After { installed, retired }, old_bytes)
            if retired.is_some() == old_bytes.is_some() =>
        {
            Ok(InstallationObservation::After {
                installed,
                bytes,
                retired: retired.zip(old_bytes),
                parent,
                pending_name,
            })
        }
        (InstallationFiles::Before { .. } | InstallationFiles::After { .. }, _) => {
            Err(SourceSnapshotError::Changed)
        }
    }
}

#[cfg(test)]
mod tests;

mod complete;
