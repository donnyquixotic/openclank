//! Source installation replaces local frames with fresh complete-owner callbacks.

use super::transition::InstallationFiles;
use super::{
    OsStr, PendingFile, PrivateError, PrivateFile, PrivateFileError, require_child_name,
    require_outside,
};
use crate::filesystem::identity::outside::scope::rules_lock::sources::replacement::ReplacementError;

impl PendingFile {
    /// Retains no-replace installation while the source owner supplies each original check frame.
    pub(in crate::filesystem::identity::outside) fn install_new_for_sources(
        self,
        name: &OsStr,
        mut guard: impl FnMut(InstallationFiles<'_>) -> Result<(), ReplacementError>,
    ) -> Result<PrivateFile, ReplacementError> {
        require_child_name(name).map_err(PrivateFileError::from)?;
        guard(InstallationFiles::Before {
            pending: &self.0,
            original: None,
        })?;
        let outside = self.0.parent.outside();
        require_outside(
            &outside.canonical_path().join(name),
            &outside.repository,
            &outside.worktree,
        )
        .map_err(PrivateError::from)
        .map_err(PrivateFileError::from)?;
        let installed = self.install_transition(name, super::rename_new, &mut guard)?;
        guard(InstallationFiles::After {
            installed: &installed,
            retired: None,
        })?;
        Ok(installed)
    }
}

#[cfg(test)]
mod tests;
