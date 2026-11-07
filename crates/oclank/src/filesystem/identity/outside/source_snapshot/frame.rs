//! Fixed bounded reads compare every original source byte between file checks in one private frame.

use std::fs::File;
use std::io::{self, Read, Seek};

use super::{MAX_SOURCE_BYTES, SourceSnapshotError};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::control::VerificationControl;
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
    let mut borrowed = file;
    control.query(|| borrowed.rewind()).map_err(read_error)?;
    let mut reader = borrowed.take(MAX_SOURCE_BYTES as u64 + 1);
    let mut buffer = [0; 8192];
    let mut offset = 0;
    let mut equal = true;
    loop {
        let count = match control.query(|| reader.read(&mut buffer)) {
            Ok(count) => count,
            Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(read_error(error)),
        };
        if count == 0 {
            break;
        }
        let end = offset + count;
        equal &= expected.get(offset..end) == Some(&buffer[..count]);
        offset = end;
        if offset > MAX_SOURCE_BYTES {
            return Err(SourceSnapshotError::TooLarge);
        }
    }
    Ok(equal && offset == expected.len())
}

fn read_error(error: IdentityError) -> SourceSnapshotError {
    match error {
        IdentityError::Io(error) => SourceSnapshotError::Io(error),
        error => PrivateFileError::from(error).into(),
    }
}

#[cfg(test)]
mod tests;
