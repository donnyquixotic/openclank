//! Replaced-file checks retain every original query between complete source-owner frames.

use super::super::transition::InstallationFiles;
use super::{PendingFile, PrivateFile, PrivateFileError, ReplacedFile, RetiredFile, same_file};
use crate::filesystem::identity::outside::scope::rules_lock::sources::replacement::ReplacementError;

impl PendingFile {
    /// Preserves native replacement while each inherited frame checks the complete source owner.
    pub(in crate::filesystem::identity::outside) fn replace_for_sources(
        self,
        original: PrivateFile,
        mut guard: impl FnMut(InstallationFiles<'_>) -> Result<(), ReplacementError>,
    ) -> Result<ReplacedFile, ReplacementError> {
        {
            // Adjacent calls preserve distinct wrapper boundaries, each with a fresh complete frame.
            let mut before = || {
                guard(InstallationFiles::Before {
                    pending: &self.0,
                    original: Some(&original),
                })
            };
            before()?;
            before()?;
            before()?;
            original.require_location_fact(&self.0.parent, &original.name)?;
            before()?;
            if same_file(self.0.file(), original.file()).map_err(PrivateFileError::from)? {
                return Err(PrivateFileError::Changed.into());
            }
            before()?;
        }
        let replaced = self.replace_transition(original, super::rename_existing, &mut guard)?;
        replaced.recheck_for_sources(&mut guard)?;
        Ok(replaced)
    }
}

impl ReplacedFile {
    /// Retains both originals only after the second complete six-frame replaced-file check.
    pub(in crate::filesystem::identity::outside) fn into_parts_for_sources(
        self,
        guard: &mut impl FnMut(InstallationFiles<'_>) -> Result<(), ReplacementError>,
    ) -> Result<(PrivateFile, RetiredFile), ReplacementError> {
        self.recheck_for_sources(guard)?;
        Ok((self.installed, self.retired))
    }

    fn recheck_for_sources(
        &self,
        guard: &mut impl FnMut(InstallationFiles<'_>) -> Result<(), ReplacementError>,
    ) -> Result<(), ReplacementError> {
        let mut after = || {
            guard(InstallationFiles::After {
                installed: &self.installed,
                retired: Some(&self.retired),
            })
        };
        after()?;
        after()?;
        self.retired.require_profile()?;
        after()?;
        after()?;
        super::require_absent_query(|| {
            self.installed
                .parent
                .outside()
                .native
                .directory()
                .0
                .symlink_metadata(&self.pending_name)
                .map(|_| ())
        })?;
        after()?;
        after()?;
        Ok(())
    }
}
