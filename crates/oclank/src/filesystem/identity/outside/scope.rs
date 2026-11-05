//! Stored associations must agree with discovery and preserve established inner roots.

use std::path::Path;

use oclank_core::permissions::RepositoryBinding;
use oclank_core::record::{GitDirectories, IdentityPathError};

use super::association::{AssociationError, StoredAssociation};
use super::binding_lock::{BindingLock, BindingLockError};
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::discovery::{DiscoveryError, RepositoryDiscovery};
use crate::filesystem::identity::marker::{GitMarker, MarkerError};

/// Why a live candidate and a stored association cannot share a scope.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ScopeError {
    #[error(transparent)]
    Lock(#[from] BindingLockError),
    #[error(transparent)]
    Discovery(#[from] DiscoveryError),
    #[error(transparent)]
    Association(#[from] AssociationError),
    #[error(transparent)]
    Marker(#[from] MarkerError),
    #[error(transparent)]
    Representation(#[from] IdentityPathError),
    #[error("an established ancestor belongs to a different repository scope")]
    ScopeConflict,
    #[error("discovery skipped an established inner worktree")]
    SkippedWorktree,
    #[error("an established inner worktree has no Git marker at its own root")]
    MissingEstablishedLayout,
}

/// Checks the lock's original roots and represents the current discovery without activating authority.
pub(crate) fn candidate(
    lock: &BindingLock,
    discovery: &mut RepositoryDiscovery,
) -> Result<RepositoryBinding, ScopeError> {
    discovery.recheck()?;
    lock.require_roots(discovery.repository(), discovery.worktree())?;
    let binding = represented(
        discovery.repository(),
        discovery.worktree(),
        discovery.git(),
        discovery.common(),
    )?;
    discovery.recheck()?;
    Ok(binding)
}

/// Checks one retained ancestor against a live candidate, refusing skipped inner roots.
///
/// The caller still inspects and retains every participating ancestor under the lock.
pub(crate) fn require_scope(
    candidate: &RepositoryBinding,
    association: &mut StoredAssociation<'_>,
) -> Result<(), ScopeError> {
    let stored = association.binding()?;
    if stored.repository() != candidate.repository()
        || stored.git().common_dir() != candidate.git().common_dir()
    {
        return Err(ScopeError::ScopeConflict);
    }
    if stored.worktree() == candidate.worktree() {
        association.require_match(candidate)?;
    } else if Path::new(stored.worktree()).starts_with(candidate.worktree()) {
        let current = match GitMarker::open(association.directory())? {
            GitMarker::Absent(_) => return Err(ScopeError::MissingEstablishedLayout),
            GitMarker::Ordinary(layout) => represented(
                layout.repository(),
                layout.repository(),
                layout.git(),
                layout.git(),
            )?,
            GitMarker::Linked(layout) => represented(
                layout.repository(),
                layout.worktree(),
                layout.git(),
                layout.common(),
            )?,
        };
        association.require_match(&current)?;
        return Err(ScopeError::SkippedWorktree);
    }
    Ok(())
}

fn represented(
    repository: &DirectoryIdentity,
    worktree: &DirectoryIdentity,
    git: &DirectoryIdentity,
    common: &DirectoryIdentity,
) -> Result<RepositoryBinding, IdentityPathError> {
    RepositoryBinding::new(
        repository.recorded_path().to_owned(),
        worktree.recorded_path().to_owned(),
        GitDirectories::new(
            git.recorded_path().to_owned(),
            common.recorded_path().to_owned(),
        )?,
    )
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
