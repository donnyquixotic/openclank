//! Stored associations close the original lock, worktree and protected bytes as one owner.

use super::{CheckedPrivateDirectory, PrivateDirectory, PrivateError, VerificationControl};
use crate::filesystem::identity::outside::OutsideDirectory;
use crate::filesystem::identity::outside::association::{
    AssociationError, AssociationVerification,
};
use crate::filesystem::identity::outside::binding_file::protected::ProtectedSnapshotError;
use crate::filesystem::identity::outside::binding_lock::BindingLockError;
use crate::filesystem::identity::outside::private_file::PrivateFile;

impl From<PrivateError> for AssociationError {
    fn from(error: PrivateError) -> Self {
        Self::Lock(error.into())
    }
}

impl PrivateDirectory {
    /// Verifies every original association dependency without borrowing proof across an effect.
    pub(in crate::filesystem::identity::outside) fn verify_stored_association(
        &self,
        data: &OutsideDirectory,
        lock: &PrivateFile,
        association: &mut AssociationVerification<'_>,
        control: VerificationControl<'_>,
    ) -> Result<(), AssociationError> {
        control.checkpoint().map_err(PrivateError::from)?;
        let parent = self.binding_lock_parent(lock)?;
        let worktree = association.directory();
        let mut equal = false;
        self.verify_native_routed(
            &[data],
            std::iter::once(worktree.native.as_ref()),
            control,
            |checked| {
                let bindings = CheckedPrivateDirectory::new(parent, checked.native());
                lock.recheck_within(&bindings)
                    .map_err(BindingLockError::from)?;
                equal = association.recheck_within(checked)?;
                lock.recheck_within(&bindings)
                    .map_err(BindingLockError::from)?;
                Ok(())
            },
            |additional, error| match additional {
                Some(_) => AssociationError::Identity(error),
                None => AssociationError::from(PrivateError::from(error)),
            },
        )?;
        if !equal {
            return Err(ProtectedSnapshotError::Changed.into());
        }
        Ok(())
    }
}
