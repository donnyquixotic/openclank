//! Stored associations must agree with discovery and preserve established inner roots.

use std::path::Path;
use std::sync::Arc;

use oclank_core::permissions::RepositoryBinding;
use oclank_core::record::{GitDirectories, IdentityPathError};

use super::association::{
    AssociationAbsence, AssociationAbsenceError, AssociationError, StoredAssociation,
};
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
    #[error("an association appeared after initial absence")]
    AssociationAppeared,
}

impl From<AssociationAbsenceError> for ScopeError {
    fn from(error: AssociationAbsenceError) -> Self {
        match error {
            AssociationAbsenceError::Invalid(error) => Self::Association(error),
            AssociationAbsenceError::Appeared => Self::AssociationAppeared,
        }
    }
}

enum Observation<'lock> {
    Present(StoredAssociation<'lock>),
    Absent(AssociationAbsence<'lock>),
}

/// Retained scope evidence; first assertion, creation and current-source activation remain required.
pub(crate) struct BindingScope<'lock> {
    lock: &'lock BindingLock,
    discovery: RepositoryDiscovery,
    binding: RepositoryBinding,
    observations: Vec<Observation<'lock>>,
    established: bool,
}

impl<'lock> BindingScope<'lock> {
    /// Inspects the invocation itself and every physical ancestor without changing the store.
    pub(crate) fn select(
        lock: &'lock BindingLock,
        discovery: RepositoryDiscovery,
    ) -> Result<Self, ScopeError> {
        Self::select_with(lock, discovery, StoredAssociation::open)
    }

    fn select_with(
        lock: &'lock BindingLock,
        mut discovery: RepositoryDiscovery,
        mut lookup: impl FnMut(
            &'lock BindingLock,
            &Arc<DirectoryIdentity>,
        ) -> Result<Option<StoredAssociation<'lock>>, AssociationError>,
    ) -> Result<Self, ScopeError> {
        let binding = candidate(lock, &mut discovery)?;
        let mut observations = Vec::new();
        let mut established = false;
        for directory in discovery.ancestor_directories() {
            let observation = if let Some(mut association) = lookup(lock, directory)? {
                require_scope(&binding, &mut association)?;
                established |= directory.recorded_path() == binding.worktree();
                Observation::Present(association)
            } else {
                Observation::Absent(AssociationAbsence::from_missing(lock, directory))
            };
            observations.push(observation);
        }
        let mut selected = Self {
            lock,
            discovery,
            binding,
            observations,
            established,
        };
        selected.recheck()?;
        Ok(selected)
    }

    /// Borrows the current represented candidate after rechecking every retained observation.
    pub(crate) fn binding(&mut self) -> Result<&RepositoryBinding, ScopeError> {
        self.recheck()?;
        Ok(&self.binding)
    }

    /// Reports whether the exact selected worktree already has its matching association.
    pub(crate) fn is_established(&mut self) -> Result<bool, ScopeError> {
        self.recheck()?;
        Ok(self.established)
    }

    /// Rechecks original discovery, immutable associations and every observed absence.
    pub(crate) fn recheck(&mut self) -> Result<(), ScopeError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(
                crate::filesystem::identity::native::control::VerificationControl::unbounded(),
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.lock
                .require_roots(self.discovery.repository(), self.discovery.worktree())?;
            self.discovery.recheck()?;
            for observation in &mut self.observations {
                match observation {
                    Observation::Present(association) => association.recheck()?,
                    Observation::Absent(absence) => absence.recheck()?,
                }
            }
            self.discovery.recheck()?;
            self.lock.recheck()?;
            Ok(())
        }
    }

    /// Repeats complete durability for every participating association and the original lock.
    pub(crate) fn sync_durable(&mut self) -> Result<(), ScopeError> {
        self.sync_with(StoredAssociation::sync_durable, BindingLock::sync_durable)
    }

    fn sync_with(
        &mut self,
        mut synchronize: impl FnMut(&mut StoredAssociation<'lock>) -> Result<(), AssociationError>,
        synchronize_lock: impl FnOnce(&BindingLock) -> Result<(), BindingLockError>,
    ) -> Result<(), ScopeError> {
        self.recheck()?;
        for index in 0..self.observations.len() {
            if let Observation::Present(association) = &mut self.observations[index] {
                synchronize(association)?;
                self.recheck()?;
            }
        }
        synchronize_lock(self.lock)?;
        self.recheck()
    }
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

pub(crate) mod assertion;

pub(crate) mod creation;

pub(crate) mod rules_lock;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity::outside) mod frame;
#[cfg(target_os = "linux")]
pub(super) use frame::ScopeVerification;
