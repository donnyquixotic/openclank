//! Stored associations close the original lock, worktree and protected bytes as one owner.

use super::{CheckedPrivateDirectory, PrivateDirectory, PrivateError, VerificationControl};
use crate::filesystem::identity::outside::association::AssociationError;
use crate::filesystem::identity::outside::binding_file::protected::{
    ProtectedBindingSnapshot, ProtectedSnapshotError, frame,
};
use crate::filesystem::identity::outside::binding_lock::BindingLockError;
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};
use crate::filesystem::identity::outside::{DirectoryIdentity, OutsideDirectory};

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
        worktree: &DirectoryIdentity,
        snapshot: &mut ProtectedBindingSnapshot,
        control: VerificationControl<'_>,
    ) -> Result<(), AssociationError> {
        control.checkpoint().map_err(PrivateError::from)?;
        let mut next = Some(self);
        let mut lock_parent = None;
        while let Some(namespace) = next {
            if std::ptr::eq(namespace, lock.parent().as_ref()) {
                lock_parent = Some(namespace);
                break;
            }
            next = namespace.parent.as_deref();
        }
        let parent =
            lock_parent.ok_or_else(|| BindingLockError::from(PrivateFileError::Changed))?;
        let (file, bytes) = snapshot.original_parts();
        if !std::ptr::eq(self, file.parent().as_ref()) {
            return Err(ProtectedSnapshotError::from(PrivateFileError::Changed).into());
        }
        let mut equal = false;
        self.verify_native_routed(
            &[data],
            std::iter::once(worktree.native.as_ref()),
            control,
            |checked| {
                let bindings = CheckedPrivateDirectory::new(parent, checked.native());
                lock.recheck_within(&bindings)
                    .map_err(BindingLockError::from)?;
                equal = frame::check_present(file, bytes, checked)?;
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
