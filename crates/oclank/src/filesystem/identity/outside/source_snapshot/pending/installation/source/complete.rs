//! Each original installation frame repeats the complete owner without nested local frames.

use super::{
    InstallationFiles, InstallationObservation, InstalledFiles, Observation, PendingFile,
    PrivateDirectory, RetiredFile, SourceSnapshot, SourceSnapshotError,
    SyncedPendingSourceSnapshot, installation_observation, read_body,
};
use crate::filesystem::identity::outside::scope::rules_lock::sources::replacement::ReplacementError;
use crate::filesystem::identity::outside::source_snapshot::check_absent_query;
use std::ffi::OsStr;
use std::fs::File;
use std::sync::Arc;

impl SyncedPendingSourceSnapshot {
    /// Installs the original objects with a fresh complete-source check at every original boundary.
    pub(in crate::filesystem::identity::outside) fn install_for_sources(
        self,
        original: SourceSnapshot,
        guard: impl FnMut(InstallationObservation<'_>) -> Result<(), ReplacementError>,
    ) -> Result<SourceSnapshot, ReplacementError> {
        self.install_sources_with(original, guard, read_body)
    }

    fn install_sources_with(
        self,
        original: SourceSnapshot,
        mut guard: impl FnMut(InstallationObservation<'_>) -> Result<(), ReplacementError>,
        mut read: impl FnMut(&File) -> Result<Vec<u8>, SourceSnapshotError>,
    ) -> Result<SourceSnapshot, ReplacementError> {
        let before = InstallationObservation::Before {
            original: original.observation(),
            pending: self.0.verification(),
        };
        guard(before)?;
        guard(before)?;
        {
            let observed = read(self.0.file.checked().file())?;
            guard(before)?;
            require_bytes(&observed, &self.0.bytes)?;
        }
        guard(before)?;
        if original.bytes().is_some() {
            guard(before)?;
        }
        guard(before)?;
        if original.bytes().is_some() {
            guard(before)?;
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
        let super::super::super::PendingSourceSnapshot {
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
        let observation = InstallationObservation::After {
            installed: &file,
            bytes: &bytes,
            retired: retired.as_ref().map(|(old, bytes)| (old, bytes.as_slice())),
            parent: &parent,
            pending_name: &pending_name,
        };
        let mut after = || guard(observation);
        after()?;
        after()?;
        file.require_location_fact(&parent, &name)?;
        after()?;
        // The active source's existing byte leaf supplies each single-frame readback.
        after()?;
        after()?;
        after()?;
        if let Some((old, old_bytes)) = &retired {
            require_retired_read(old, old_bytes, &mut after, &mut read)?;
        }
        after()?;
        check_absent_query(|| {
            parent
                .outside()
                .native
                .directory()
                .0
                .symlink_metadata(&pending_name)
                .map(|_| ())
        })?;
        after()?;
        after()?;
        after()?;
        after()?;
        Ok(SourceSnapshot(Observation::Present { file, bytes }))
    }
}

fn install_files(
    pending: PendingFile,
    bytes: &[u8],
    original: Observation,
    parent: &Arc<PrivateDirectory>,
    name: &OsStr,
    pending_name: &OsStr,
    guard: &mut impl FnMut(InstallationObservation<'_>) -> Result<(), ReplacementError>,
) -> Result<InstalledFiles, ReplacementError> {
    match original {
        Observation::Present {
            file,
            bytes: old_bytes,
        } => {
            let mut check_files = |files: InstallationFiles<'_>| {
                guard(installation_observation(
                    files,
                    bytes,
                    Some(&old_bytes),
                    parent,
                    name,
                    pending_name,
                )?)
            };
            let replaced = pending.replace_for_sources(file, &mut check_files)?;
            let (installed, retired) = replaced.into_parts_for_sources(&mut check_files)?;
            Ok((installed, Some((retired, old_bytes))))
        }
        Observation::Absent { .. } => {
            let installed = pending.install_new_for_sources(name, |files| {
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

fn require_retired_read(
    file: &RetiredFile,
    expected: &[u8],
    after: &mut impl FnMut() -> Result<(), ReplacementError>,
    read: &mut impl FnMut(&File) -> Result<Vec<u8>, SourceSnapshotError>,
) -> Result<(), ReplacementError> {
    after()?;
    after()?;
    file.require_profile()?;
    after()?;
    let observed = read(file.file())?;
    after()?;
    file.require_profile()?;
    after()?;
    require_bytes(&observed, expected)?;
    after()?;
    Ok(())
}

fn require_bytes(observed: &[u8], expected: &[u8]) -> Result<(), SourceSnapshotError> {
    if observed != expected {
        return Err(SourceSnapshotError::Changed);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
