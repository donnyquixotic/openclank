//! Fixed source, locator and association readers compare complete bounded bytes under each native IO guard.

use std::fs::File;
use std::io::{self, Read, Seek};

use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::control::VerificationControl;

/// Why a fixed complete byte comparison could not finish.
#[derive(Debug, thiserror::Error)]
pub(in crate::filesystem::identity) enum ComparisonError {
    #[error(transparent)]
    Native(IdentityError),
    #[error("bounded byte input exceeds its limit")]
    TooLarge,
}

/// Compares every byte through EOF, observing at most the fixed owner's limit plus one byte.
pub(in crate::filesystem::identity) fn compare<const LIMIT: usize>(
    file: &File,
    expected: &[u8],
    control: VerificationControl<'_>,
) -> Result<bool, ComparisonError> {
    let mut borrowed = file;
    compare_reader::<LIMIT>(&mut borrowed, expected, control)
}

/// Compares complete bytes while preserving the locator owner's exclusive reader borrow.
pub(in crate::filesystem::identity) fn compare_mut<const LIMIT: usize>(
    file: &mut File,
    expected: &[u8],
    control: VerificationControl<'_>,
) -> Result<bool, ComparisonError> {
    compare_reader::<LIMIT>(file, expected, control)
}

fn compare_reader<const LIMIT: usize>(
    reader: &mut (impl Read + Seek),
    expected: &[u8],
    control: VerificationControl<'_>,
) -> Result<bool, ComparisonError> {
    control
        .query(|| reader.rewind())
        .map_err(ComparisonError::Native)?;
    let mut reader = reader.take(LIMIT as u64 + 1);
    let mut buffer = [0; 8192];
    let mut offset = 0;
    let mut equal = true;
    loop {
        let count = match control.query(|| reader.read(&mut buffer)) {
            Ok(count) => count,
            Err(IdentityError::Io(error)) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(ComparisonError::Native(error)),
        };
        if count == 0 {
            break;
        }
        let end = offset + count;
        equal &= expected.get(offset..end) == Some(&buffer[..count]);
        offset = end;
        if offset > LIMIT {
            return Err(ComparisonError::TooLarge);
        }
    }
    Ok(equal && offset == expected.len())
}
