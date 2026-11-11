//! Context metadata retains original selections independently of source transaction locks.

use std::path::Path;
use std::sync::Arc;

use super::binding_lock::{BindingLock, BindingLockError};
use super::private_file::PrivateFileError;
use super::{OutsideDirectory, OutsideError};
use crate::filesystem::identity::discovery::RepositoryDiscovery;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::{NativeDirectory, graph};
use crate::filesystem::identity::{DirectoryIdentity, IdentityError};

/// Original native roots for later contextual checks, without content or source authority.
pub(crate) struct ContextOrigins {
    repository: Arc<DirectoryIdentity>,
    worktree: Arc<DirectoryIdentity>,
    data: Arc<NativeDirectory>,
}

impl ContextOrigins {
    /// Opens the actual data root outside the selected repository without source locks or profiles.
    pub(crate) fn open(discovery: &RepositoryDiscovery, data: &Path) -> Result<Self, OutsideError> {
        let data =
            OutsideDirectory::open_existing(data, discovery.repository(), discovery.worktree())?;
        let origins = Self {
            repository: Arc::clone(discovery.repository()),
            worktree: Arc::clone(discovery.worktree()),
            data: data.native,
        };
        origins.recheck()?;
        Ok(origins)
    }

    /// Retains one plain root as both R and W, allowing the data directory beneath it.
    pub(crate) fn plain(root: &Arc<DirectoryIdentity>, data: &Path) -> Result<Self, IdentityError> {
        let origins = Self {
            repository: Arc::clone(root),
            worktree: Arc::clone(root),
            data: NativeDirectory::open(data)?,
        };
        origins.recheck()?;
        Ok(origins)
    }

    /// Retains metadata from the same discovery and actual data selection that acquired the lock.
    ///
    /// No lock or source token is retained; publication and contextual classification remain separate.
    pub(crate) fn retain(
        discovery: &RepositoryDiscovery,
        lock: &BindingLock,
    ) -> Result<Self, BindingLockError> {
        lock.require_roots(discovery.repository(), discovery.worktree())?;
        let data = lock.data();
        if !Arc::ptr_eq(discovery.repository(), &data.repository)
            || !Arc::ptr_eq(discovery.worktree(), &data.worktree)
        {
            return Err(BindingLockError::WrongRoots);
        }
        let origins = Self {
            repository: Arc::clone(discovery.repository()),
            worktree: Arc::clone(discovery.worktree()),
            data: Arc::clone(&data.native),
        };
        origins.recheck().map_err(PrivateFileError::from)?;
        lock.recheck()?;
        Ok(origins)
    }

    /// Borrows the original main-repository anchor without reopening its canonical name.
    pub(crate) const fn repository(&self) -> &Arc<DirectoryIdentity> {
        &self.repository
    }

    /// Borrows the original worktree anchor for this origin.
    pub(crate) const fn worktree(&self) -> &Arc<DirectoryIdentity> {
        &self.worktree
    }

    /// Borrows the invocation's actual data-root selection without UTF-8 conversion.
    pub(crate) const fn data(&self) -> &Arc<NativeDirectory> {
        &self.data
    }

    /// Rechecks only original metadata selections; this does not validate sources or exclusions.
    pub(crate) fn recheck(&self) -> Result<(), IdentityError> {
        self.recheck_controlled(VerificationControl::unbounded())
    }

    /// Checks all original identity dependencies in one fresh frame under the caller's controls.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), IdentityError> {
        let roots = [
            self.repository.native.as_ref(),
            self.worktree.native.as_ref(),
            self.data.as_ref(),
        ];
        graph::verify_roots_controlled(roots, control, |checked| {
            for root in roots {
                checked.require(root)?;
            }
            Ok(())
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
