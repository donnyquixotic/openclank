//! Complete binding scopes retain original private facets around every discovery and association leaf.

use super::{CheckedPrivateDirectory, PrivateDirectory, PrivateError, VerificationControl};
use crate::filesystem::identity::outside::OutsideDirectory;
use crate::filesystem::identity::outside::association::AssociationError;
use crate::filesystem::identity::outside::binding_file::protected::ProtectedSnapshotError;
use crate::filesystem::identity::outside::binding_lock::BindingLockError;
use crate::filesystem::identity::outside::private_file::PrivateFile;
use crate::filesystem::identity::outside::scope::frame::ScopeRoot;
use crate::filesystem::identity::outside::scope::{ScopeError, ScopeVerification};

impl From<PrivateError> for ScopeError {
    fn from(error: PrivateError) -> Self {
        Self::Lock(error.into())
    }
}

impl PrivateDirectory {
    /// Verifies all original scope dependencies before returning any complete scope result.
    pub(in crate::filesystem::identity::outside) fn verify_scope(
        &self,
        data: &OutsideDirectory,
        lock: &PrivateFile,
        scope: &mut ScopeVerification<'_>,
        control: VerificationControl<'_>,
    ) -> Result<(), ScopeError> {
        control.checkpoint().map_err(PrivateError::from)?;
        let parent = self.binding_lock_parent(lock)?;
        let roots = scope.original_directories()?;
        let mut equal = false;
        self.verify_native_routed(
            &[data],
            roots.iter().map(ScopeRoot::directory),
            control,
            |checked| {
                let bindings = CheckedPrivateDirectory::new(parent, checked.native());
                lock.recheck_within(&bindings)
                    .map_err(BindingLockError::from)?;
                equal = scope.recheck_within(checked.native(), checked)?;
                lock.recheck_within(&bindings)
                    .map_err(BindingLockError::from)?;
                Ok(())
            },
            |additional, error| match additional.and_then(|index| roots.get(index)) {
                Some(root) => root.failure(error),
                None => ScopeError::from(PrivateError::from(error)),
            },
        )?;
        if !equal {
            return Err(AssociationError::from(ProtectedSnapshotError::Changed).into());
        }
        Ok(())
    }
}
