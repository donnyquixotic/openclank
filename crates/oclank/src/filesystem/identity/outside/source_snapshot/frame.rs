//! Fixed bounded reads compare every original source byte between file checks in one private frame.

use std::fs::File;

use super::{MAX_SOURCE_BYTES, SourceSnapshotError};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::outside::byte_comparison::{self, ComparisonError};
use crate::filesystem::identity::outside::private::CheckedPrivateDirectory;
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};

/// Checks the original file on both sides of its complete bounded byte comparison.
pub(in crate::filesystem::identity::outside) fn check_present(
    file: &PrivateFile,
    expected: &[u8],
    checked: &CheckedPrivateDirectory<'_, '_>,
) -> Result<bool, SourceSnapshotError> {
    file.recheck_within(checked)?;
    let equal = compare_bytes(file.file(), expected, checked.controls())?;
    file.recheck_within(checked)?;
    Ok(equal)
}

fn compare_bytes(
    file: &File,
    expected: &[u8],
    control: VerificationControl<'_>,
) -> Result<bool, SourceSnapshotError> {
    byte_comparison::compare::<MAX_SOURCE_BYTES>(file, expected, control).map_err(|error| {
        match error {
            ComparisonError::Native(error) => read_error(error),
            ComparisonError::TooLarge => SourceSnapshotError::TooLarge,
        }
    })
}

fn read_error(error: IdentityError) -> SourceSnapshotError {
    match error {
        IdentityError::Io(error) => SourceSnapshotError::Io(error),
        error => PrivateFileError::from(error).into(),
    }
}

#[cfg(test)]
mod tests;
