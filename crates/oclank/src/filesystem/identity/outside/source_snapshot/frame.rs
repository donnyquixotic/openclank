//! Fixed source leaves retain exact bytes or the original missing name inside their complete private frame.

use std::ffi::OsStr;
use std::fs::File;
use std::io;

use super::{MAX_SOURCE_BYTES, Observation, SourceSnapshot, SourceSnapshotError};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::require_child_name;
use crate::filesystem::identity::outside::byte_comparison::{self, ComparisonError};
use crate::filesystem::identity::outside::private::{
    CheckedPrivateDirectory, PrivateDirectory, PrivateError,
};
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

/// Repeats the original no-follow absence lookup and applies controls to ordinary missing results.
pub(in crate::filesystem::identity::outside) fn check_absent(
    parent: &PrivateDirectory,
    name: &OsStr,
    checked: &CheckedPrivateDirectory<'_, '_>,
) -> Result<(), SourceSnapshotError> {
    checked.require(parent)?;
    require_child_name(name).map_err(PrivateError::from)?;
    let present = checked
        .controls()
        .query_owner(|| {
            match rustix::fs::statat(
                &parent.outside().native.directory().0,
                name,
                rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
            )
            .map_err(io::Error::from)
            {
                Ok(_) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(IdentityError::from(error)),
            }
        })
        .map_err(absence_error)?;
    if present {
        return Err(SourceSnapshotError::Changed);
    }
    Ok(())
}

fn absence_error(error: IdentityError) -> SourceSnapshotError {
    match error {
        IdentityError::Io(error) => SourceSnapshotError::Io(error),
        error => PrivateError::from(error).into(),
    }
}

/// Borrowed original file facts or exact absence; this contains no completed verification.
#[derive(Clone, Copy)]
pub(in crate::filesystem::identity::outside) enum SourceObservation<'source> {
    Present {
        file: &'source PrivateFile,
        bytes: &'source [u8],
    },
    Absent {
        parent: &'source PrivateDirectory,
        name: &'source OsStr,
    },
}

impl SourceSnapshot {
    /// Borrows original observations without opening, checking or replacing any object.
    pub(in crate::filesystem::identity::outside) fn observation(&self) -> SourceObservation<'_> {
        match &self.0 {
            Observation::Present { file, bytes } => SourceObservation::Present { file, bytes },
            Observation::Absent { parent, name } => SourceObservation::Absent { parent, name },
        }
    }
}

impl<'source> SourceObservation<'source> {
    /// Borrows the original present file without selecting or checking a replacement.
    pub(in crate::filesystem::identity::outside) const fn original_file(
        self,
    ) -> Option<&'source PrivateFile> {
        match self {
            Self::Present { file, .. } => Some(file),
            Self::Absent { .. } => None,
        }
    }

    /// Borrows the exact original private parent without performing or retaining a check.
    pub(in crate::filesystem::identity::outside) fn original_parent(
        self,
    ) -> &'source PrivateDirectory {
        match self {
            Self::Present { file, .. } => file.parent(),
            Self::Absent { parent, .. } => parent,
        }
    }

    /// Checks complete original bytes or exact absence inside the owner's opened private frame.
    pub(in crate::filesystem::identity::outside) fn recheck_within(
        self,
        checked: &CheckedPrivateDirectory<'_, '_>,
    ) -> Result<bool, SourceSnapshotError> {
        match self {
            Self::Present { file, bytes } => check_present(file, bytes, checked),
            Self::Absent { parent, name } => {
                check_absent(parent, name, checked)?;
                Ok(true)
            }
        }
    }
}

/// Checks the original detached object and bytes without making a named-file claim.
pub(in crate::filesystem::identity::outside) fn check_retired(
    file: &crate::filesystem::identity::outside::private_file::pending::replacement::RetiredFile,
    bytes: &[u8],
    checked: &CheckedPrivateDirectory<'_, '_>,
) -> Result<bool, SourceSnapshotError> {
    file.recheck_within(checked)?;
    let equal = compare_bytes(file.file(), bytes, checked.controls())?;
    file.recheck_within(checked)?;
    Ok(equal)
}
