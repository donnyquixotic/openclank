//! Fixed file metadata checks remain inside the original complete private namespace frame.

use super::{PrivateDirectory, VerificationControl};
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};

impl PrivateDirectory {
    /// Checks this exact original parent's named file before releasing the complete private frame.
    pub(in crate::filesystem::identity::outside) fn verify_file(
        &self,
        file: &PrivateFile,
        control: VerificationControl<'_>,
    ) -> Result<(), PrivateFileError> {
        control.checkpoint().map_err(super::PrivateError::from)?;
        if !std::ptr::eq(self, file.parent().as_ref()) {
            return Err(PrivateFileError::Changed);
        }
        self.verify(control, |checked| file.recheck_within(checked))
    }
}
