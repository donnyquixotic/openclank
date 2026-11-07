//! Protected association-byte checks retain the original file's private error seam and complete frame.

use super::{PrivateDirectory, PrivateError, VerificationControl};
use crate::filesystem::identity::outside::binding_file::protected::{
    ProtectedSnapshotError, frame,
};
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};

struct AssociationFrameError(ProtectedSnapshotError);

impl From<PrivateError> for AssociationFrameError {
    fn from(error: PrivateError) -> Self {
        Self(PrivateFileError::from(error).into())
    }
}

impl PrivateDirectory {
    /// Compares complete original association bytes inside the exact original parent's private frame.
    pub(in crate::filesystem::identity::outside) fn verify_association_bytes(
        &self,
        file: &PrivateFile,
        bytes: &[u8],
        control: VerificationControl<'_>,
    ) -> Result<(), ProtectedSnapshotError> {
        control
            .checkpoint()
            .map_err(PrivateError::from)
            .map_err(PrivateFileError::from)?;
        if !std::ptr::eq(self, file.parent().as_ref()) {
            return Err(PrivateFileError::Changed.into());
        }
        let mut equal = false;
        self.verify(control, |checked| {
            equal = frame::check_present(file, bytes, checked).map_err(AssociationFrameError)?;
            Ok(())
        })
        .map_err(|error: AssociationFrameError| error.0)?;
        if !equal {
            return Err(ProtectedSnapshotError::Changed);
        }
        Ok(())
    }
}
