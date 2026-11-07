//! Protected association byte comparisons keep the original file guards and typed read errors.

use std::fs::File;

use super::{BindingFileError, ProtectedSnapshotError};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::outside::byte_comparison::{self, ComparisonError};
use crate::filesystem::identity::outside::private::CheckedPrivateDirectory;
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};
use oclank_core::permissions::MAX_REPOSITORY_BINDING_BYTES;

/// Checks the original named file on both sides of its complete bounded byte comparison.
pub(in crate::filesystem::identity::outside) fn check_present(
    file: &PrivateFile,
    expected: &[u8],
    checked: &CheckedPrivateDirectory<'_, '_>,
) -> Result<bool, ProtectedSnapshotError> {
    file.recheck_within(checked)?;
    let equal = compare_bytes(file.file(), expected, checked.controls())?;
    file.recheck_within(checked)?;
    Ok(equal)
}

fn compare_bytes(
    file: &File,
    expected: &[u8],
    control: VerificationControl<'_>,
) -> Result<bool, ProtectedSnapshotError> {
    byte_comparison::compare::<MAX_REPOSITORY_BINDING_BYTES>(file, expected, control).map_err(
        |error| match error {
            ComparisonError::Native(IdentityError::Io(error)) => {
                BindingFileError::from(error).into()
            }
            ComparisonError::Native(error) => PrivateFileError::from(error).into(),
            ComparisonError::TooLarge => BindingFileError::TooLarge.into(),
        },
    )
}

#[cfg(test)]
mod tests;
