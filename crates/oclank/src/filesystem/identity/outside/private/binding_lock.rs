//! The binding lock composes its original data, private namespaces and named file in one frame.

use super::{CheckedPrivateDirectory, PrivateDirectory, VerificationControl};
use crate::filesystem::identity::outside::OutsideDirectory;
use crate::filesystem::identity::outside::binding_lock::BindingLockError;
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};

impl PrivateDirectory {
    /// Checks the binding owner's complete original namespace and file dependency union.
    pub(in crate::filesystem::identity::outside) fn verify_binding_lock(
        &self,
        data: &OutsideDirectory,
        file: &PrivateFile,
        control: VerificationControl<'_>,
    ) -> Result<(), BindingLockError> {
        control.checkpoint().map_err(super::PrivateError::from)?;
        let parent = self.binding_lock_parent(file)?;
        self.verify_with(&[data], control, |checked| {
            let parent = CheckedPrivateDirectory::new(parent, checked.native());
            file.recheck_within(&parent).map_err(BindingLockError::from)
        })
    }

    /// Finds the original named lock's pointer ancestor without completing any native check.
    pub(super) fn binding_lock_parent(
        &self,
        file: &PrivateFile,
    ) -> Result<&Self, BindingLockError> {
        let mut next = Some(self);
        while let Some(namespace) = next {
            if std::ptr::eq(namespace, file.parent().as_ref()) {
                return Ok(namespace);
            }
            next = namespace.parent.as_deref();
        }
        Err(PrivateFileError::Changed.into())
    }
}
