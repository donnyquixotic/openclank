//! Missing association names close the original lock, private chain and worktree as one owner.

use super::{CheckedPrivateDirectory, PrivateDirectory, PrivateError, VerificationControl};
use crate::filesystem::identity::outside::OutsideDirectory;
use crate::filesystem::identity::outside::association::{
    AssociationAbsence, AssociationAbsenceError, AssociationError,
};
use crate::filesystem::identity::outside::binding_lock::BindingLockError;
use crate::filesystem::identity::outside::private_file::PrivateFile;

impl From<PrivateError> for AssociationAbsenceError {
    fn from(error: PrivateError) -> Self {
        AssociationError::from(error).into()
    }
}

impl PrivateDirectory {
    /// Rechecks a full original missing slot, never a newly discovered association.
    pub(in crate::filesystem::identity::outside) fn verify_association_absence(
        &self,
        data: &OutsideDirectory,
        lock: &PrivateFile,
        absence: &AssociationAbsence<'_>,
        control: VerificationControl<'_>,
    ) -> Result<(), AssociationAbsenceError> {
        control.checkpoint().map_err(PrivateError::from)?;
        let parent = self
            .binding_lock_parent(lock)
            .map_err(AssociationError::from)?;
        self.verify_native_routed(
            &[data],
            std::iter::once(absence.directory().native.as_ref()),
            control,
            |checked| {
                let bindings = CheckedPrivateDirectory::new(parent, checked.native());
                lock.recheck_within(&bindings)
                    .map_err(BindingLockError::from)
                    .map_err(AssociationError::from)?;
                absence.recheck_within(checked)?;
                lock.recheck_within(&bindings)
                    .map_err(BindingLockError::from)
                    .map_err(AssociationError::from)?;
                Ok(())
            },
            |additional, error| match additional {
                Some(_) => AssociationError::Identity(error).into(),
                None => AssociationError::from(PrivateError::from(error)).into(),
            },
        )
    }
}
