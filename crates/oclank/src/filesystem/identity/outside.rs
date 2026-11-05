//! User-authority directories must remain natively outside the selected repository roots.

use std::ffi::OsStr;
use std::path::Path;
use std::sync::Arc;

use super::native::NativeDirectory;
use super::{DirectoryIdentity, IdentityError};

/// Why an existing directory cannot provide the required outside-root proof.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OutsideError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error("authority directory lies within a selected repository or worktree")]
    InsideRepository,
}

/// An existing native directory outside the retained repository and worktree selections.
pub(crate) struct OutsideDirectory {
    native: Arc<NativeDirectory>,
    repository: Arc<DirectoryIdentity>,
    worktree: Arc<DirectoryIdentity>,
}

impl OutsideDirectory {
    /// Binds an existing caller-selected directory without reading trusted contents.
    pub(crate) fn open_existing(
        path: &Path,
        repository: &Arc<DirectoryIdentity>,
        worktree: &Arc<DirectoryIdentity>,
    ) -> Result<Self, OutsideError> {
        repository.recheck()?;
        worktree.recheck()?;
        Self::bind(NativeDirectory::open(path)?, repository, worktree)
    }

    /// Selects a real namespace child and proves that child also remains outside.
    pub(crate) fn open_child(&self, name: &OsStr) -> Result<Self, OutsideError> {
        self.recheck()?;
        Self::bind(
            self.native.open_child(name)?,
            &self.repository,
            &self.worktree,
        )
    }

    /// Borrows the exact native canonical path without a record or display conversion.
    pub(crate) fn canonical_path(&self) -> &Path {
        self.native.canonical_path()
    }

    /// Rechecks all original selections before this directory can be used.
    pub(crate) fn recheck(&self) -> Result<(), OutsideError> {
        self.repository.recheck()?;
        self.worktree.recheck()?;
        self.native.recheck()?;
        require_outside(
            self.native.canonical_path(),
            &self.repository,
            &self.worktree,
        )
    }

    fn bind(
        native: Arc<NativeDirectory>,
        repository: &Arc<DirectoryIdentity>,
        worktree: &Arc<DirectoryIdentity>,
    ) -> Result<Self, OutsideError> {
        require_outside(native.canonical_path(), repository, worktree)?;
        let selected = Self {
            native,
            repository: Arc::clone(repository),
            worktree: Arc::clone(worktree),
        };
        selected.recheck()?;
        Ok(selected)
    }
}

fn require_outside(
    path: &Path,
    repository: &DirectoryIdentity,
    worktree: &DirectoryIdentity,
) -> Result<(), OutsideError> {
    if path.starts_with(repository.recorded_path()) || path.starts_with(worktree.recorded_path()) {
        return Err(OutsideError::InsideRepository);
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;
