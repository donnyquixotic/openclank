//! User-authority directories must remain natively outside the selected repository roots.

use std::path::Path;
use std::sync::Arc;

use super::native::NativeDirectory;
use super::native::control::VerificationControl;
use super::native::graph::{self, CheckedDirectories};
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

    /// Borrows the exact native canonical path without a record or display conversion.
    pub(crate) fn canonical_path(&self) -> &Path {
        self.native.canonical_path()
    }

    /// Rechecks all original selections before this directory can be used.
    pub(crate) fn recheck(&self) -> Result<(), OutsideError> {
        self.recheck_controlled(VerificationControl::unbounded())
    }

    /// Rechecks this complete original outside owner with the operation's original controls.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), OutsideError> {
        graph::verify_roots_controlled(self.dependencies(), control, |checked| {
            self.recheck_within(&checked)
        })
    }

    /// Borrows every original repository, worktree and namespace selection dependency.
    pub(in crate::filesystem::identity) fn dependencies(&self) -> [&NativeDirectory; 3] {
        [&self.repository.native, &self.worktree.native, &self.native]
    }

    /// Checks original outside classification only within this exact dependency frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<(), OutsideError> {
        for directory in self.dependencies() {
            checked.require(directory)?;
        }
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

#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported native file context cannot retain selected roots"
    )
)]
pub(crate) mod context_origins;

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) mod byte_comparison;
