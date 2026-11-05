//! Installation retains the prepared object and advances only its exact worktree observation.

use std::ffi::OsStr;

use super::PreparedAssociation;
use crate::filesystem::identity::outside::association::{AssociationError, StoredAssociation};
use crate::filesystem::identity::outside::binding_file::protected::{
    ProtectedBindingSnapshot, ProtectedSnapshotError,
};
use crate::filesystem::identity::outside::scope::assertion::AssertionError;
use crate::filesystem::identity::outside::scope::{BindingScope, Observation, ScopeError};

/// Why a prepared association cannot become a completely checked durable scope.
#[derive(Debug, thiserror::Error)]
pub(crate) enum InstallationError {
    #[error(transparent)]
    Assertion(#[from] AssertionError),
    #[error(transparent)]
    Scope(#[from] ScopeError),
    #[error(transparent)]
    Association(#[from] AssociationError),
    #[error(transparent)]
    Snapshot(#[from] ProtectedSnapshotError),
    #[error("the selected worktree has no retained absence")]
    MissingWorktree,
}

impl<'lock> PreparedAssociation<'lock, '_> {
    /// Installs the same synced file without replacement and completes scope durability.
    ///
    /// Failure consumes the prepared state and may leave unused pending or final files.
    /// Current-source validation and dependent publication remain caller obligations.
    pub(crate) fn install(self) -> Result<BindingScope<'lock>, InstallationError> {
        let assertion = self.assertion;
        let redactor = self.redactor;
        self.install_with(
            |scope| {
                assertion
                    .require_current(scope, redactor)
                    .map_err(Into::into)
            },
            BindingScope::sync_durable,
        )
    }

    fn install_with(
        self,
        mut guard: impl FnMut(&mut BindingScope<'lock>) -> Result<(), InstallationError>,
        durable: impl FnOnce(&mut BindingScope<'lock>) -> Result<(), ScopeError>,
    ) -> Result<BindingScope<'lock>, InstallationError> {
        let Self {
            mut scope,
            snapshot,
            ..
        } = self;
        guard(&mut scope)?;
        let index = scope
            .observations
            .iter()
            .position(|observation| {
                matches!(observation, Observation::Absent(directory) if directory.recorded_path() == scope.binding.worktree())
            })
            .ok_or(InstallationError::MissingWorktree)?;
        let name = format!("{}.json", scope.binding.worktree_key().as_str());
        let snapshot = snapshot.install_new(OsStr::new(&name))?;
        scope.retain_created(index, snapshot)?;
        guard(&mut scope)?;
        durable(&mut scope)?;
        guard(&mut scope)?;
        Ok(scope)
    }
}

impl BindingScope<'_> {
    fn retain_created(
        &mut self,
        index: usize,
        snapshot: ProtectedBindingSnapshot,
    ) -> Result<(), InstallationError> {
        self.recheck_installation(index)?;
        let Some(Observation::Absent(directory)) = self.observations.get(index) else {
            return Err(InstallationError::MissingWorktree);
        };
        if directory.recorded_path() != self.binding.worktree() {
            return Err(InstallationError::MissingWorktree);
        }
        let mut created = StoredAssociation::from_snapshot(self.lock, directory, snapshot)?;
        created.require_match(&self.binding)?;
        let slot = self
            .observations
            .get_mut(index)
            .ok_or(InstallationError::MissingWorktree)?;
        *slot = Observation::Present(created);
        self.established = true;
        self.recheck()?;
        Ok(())
    }

    fn recheck_installation(&mut self, installed: usize) -> Result<(), ScopeError> {
        self.lock
            .require_roots(self.discovery.repository(), self.discovery.worktree())?;
        self.discovery.recheck()?;
        for (index, observation) in self.observations.iter_mut().enumerate() {
            match observation {
                Observation::Present(association) => association.recheck()?,
                Observation::Absent(directory) if index == installed => {
                    directory.recheck().map_err(AssociationError::from)?;
                }
                Observation::Absent(directory) => {
                    if StoredAssociation::open(self.lock, directory)?.is_some() {
                        return Err(ScopeError::AssociationAppeared);
                    }
                }
            }
        }
        self.discovery.recheck()?;
        self.lock.recheck()?;
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
