//! A binding scope borrows all original lock, discovery and inclusive association inputs as one owner.

use super::{BindingLock, BindingScope, Observation, ScopeError};
use crate::filesystem::identity::discovery::DiscoveryVerification;
use crate::filesystem::identity::native::{NativeDirectory, control::VerificationControl, graph};
use crate::filesystem::identity::outside::association::{
    AssociationAbsence, AssociationError, AssociationVerification,
};
use crate::filesystem::identity::outside::private::{CheckedPrivateDirectory, PrivateError};
use crate::filesystem::identity::{IdentityError, VerificationError};

/// Disjoint original scope inputs, never a completed verification or authority token.
pub(in crate::filesystem::identity::outside) struct ScopeVerification<'observations> {
    lock: &'observations BindingLock,
    discovery: DiscoveryVerification<'observations>,
    observations: Vec<ObservationVerification<'observations>>,
}

enum ObservationVerification<'observations> {
    Present(AssociationVerification<'observations>),
    Absent(&'observations AssociationAbsence<'observations>),
}

#[derive(Clone, Copy)]
enum Component {
    Discovery,
    Association,
}

/// One original request and its failure component, without checked state.
pub(in crate::filesystem::identity::outside) struct ScopeRoot<'observations> {
    directory: &'observations NativeDirectory,
    component: Component,
}

impl BindingScope<'_> {
    /// Borrows the complete original scope while retaining exclusive association and locator readers.
    pub(super) fn verification(&mut self) -> Result<ScopeVerification<'_>, ScopeError> {
        let discovery = self.discovery.verification()?;
        let mut observations = Vec::new();
        for observation in &mut self.observations {
            observations.try_reserve(1).map_err(|_| storage())?;
            observations.push(match observation {
                Observation::Present(association) => {
                    ObservationVerification::Present(association.verification())
                }
                Observation::Absent(absence) => ObservationVerification::Absent(absence),
            });
        }
        Ok(ScopeVerification {
            lock: self.lock,
            discovery,
            observations,
        })
    }

    /// Checks the complete original scope with the operation's unchanged controls.
    pub(super) fn recheck_controlled(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), ScopeError> {
        control.checkpoint().map_err(PrivateError::from)?;
        let mut inputs = self.verification()?;
        inputs.lock.verify_scope(&mut inputs, control)
    }
}

impl<'observations> ScopeVerification<'observations> {
    /// Borrows the original held lock without supplying a completed verification.
    pub(in crate::filesystem::identity::outside) const fn binding_lock(
        &self,
    ) -> &'observations BindingLock {
        self.lock
    }

    /// Reports retained observation positions, including precise absences that need no file sync.
    pub(in crate::filesystem::identity::outside) const fn observation_count(&self) -> usize {
        self.observations.len()
    }

    /// Borrows an original present association object without replacing any observation.
    pub(in crate::filesystem::identity::outside) fn association_file(
        &mut self,
        index: usize,
    ) -> Option<&crate::filesystem::identity::outside::private_file::PrivateFile> {
        match self.observations.get_mut(index)? {
            ObservationVerification::Present(association) => Some(association.original_file()),
            ObservationVerification::Absent(_) => None,
        }
    }

    /// Requires exact original lock and association namespaces before native work.
    pub(in crate::filesystem::identity::outside) fn require_owner(
        &mut self,
        lock: &BindingLock,
    ) -> Result<(), ScopeError> {
        if !std::ptr::eq(self.lock, lock) {
            return Err(super::BindingLockError::WrongRoots.into());
        }
        for observation in &mut self.observations {
            match observation {
                ObservationVerification::Present(association) => association.require_owner(lock)?,
                ObservationVerification::Absent(absence) => absence.require_owner(lock)?,
            }
        }
        Ok(())
    }

    /// Collects every original extra native request while keeping readers separately borrowed.
    pub(in crate::filesystem::identity::outside) fn original_directories(
        &self,
    ) -> Result<Vec<ScopeRoot<'observations>>, ScopeError> {
        let mut roots = Vec::new();
        for directory in self.discovery.original_directories() {
            roots.try_reserve(1).map_err(|_| storage())?;
            roots.push(ScopeRoot {
                directory,
                component: Component::Discovery,
            });
        }
        for observation in &self.observations {
            let directory = match observation {
                ObservationVerification::Present(association) => association.directory(),
                ObservationVerification::Absent(absence) => {
                    let absence: &'observations AssociationAbsence<'observations> = absence;
                    absence.directory().as_ref()
                }
            };
            roots.try_reserve(1).map_err(|_| storage())?;
            roots.push(ScopeRoot {
                directory: directory.native.as_ref(),
                component: Component::Association,
            });
        }
        Ok(roots)
    }

    /// Checks every original scope leaf in order; a byte mismatch waits for complete closing.
    pub(in crate::filesystem::identity::outside) fn recheck_within(
        &mut self,
        native: &graph::CheckedDirectories<'_, '_>,
        private: &CheckedPrivateDirectory<'_, '_>,
    ) -> Result<bool, ScopeError> {
        let [repository, worktree] = self.discovery.root_pair();
        self.lock
            .require_roots_within(repository, worktree, native)?;
        self.discovery.recheck_within(native)?;
        for observation in &mut self.observations {
            match observation {
                ObservationVerification::Present(association) => {
                    if !association.recheck_within(private)? {
                        return Ok(false);
                    }
                }
                ObservationVerification::Absent(absence) => absence.recheck_within(private)?,
            }
        }
        Ok(true)
    }
}

impl<'observations> ScopeRoot<'observations> {
    /// Borrows the actual original native selection requested by this component.
    pub(in crate::filesystem::identity::outside) const fn directory(
        &self,
    ) -> &'observations NativeDirectory {
        self.directory
    }

    /// Routes failed-cut data only, after the graph has discarded all checked state.
    pub(in crate::filesystem::identity::outside) fn failure(
        &self,
        error: IdentityError,
    ) -> ScopeError {
        match self.component {
            Component::Discovery => ScopeError::Discovery(error.into()),
            Component::Association => ScopeError::Association(AssociationError::Identity(error)),
        }
    }
}

/// Maps failed input collection through the original lock owner.
fn storage() -> ScopeError {
    PrivateError::from(IdentityError::from(VerificationError::Storage)).into()
}

#[cfg(test)]
mod tests;
