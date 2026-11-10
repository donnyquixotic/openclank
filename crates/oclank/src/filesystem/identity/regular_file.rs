//! Live regular-file metadata supplies change stamps without reading content or granting access.

use std::io;
use std::os::fd::AsFd;

use rustix::fs::{AtFlags, FileType, FsWord, Stat, Statx, StatxFlags};

use super::name_profile::MountIdentity;
use super::native::control::VerificationControl;
use super::{IdentityError, VerificationError};

/// Why a live file cannot supply supported single-link metadata on the admitted mount.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RegularFileError {
    #[error("native regular-file profile is unsupported")]
    Unsupported,
    #[error("native regular-file observation requires a regular file")]
    WrongKind,
    #[error("live regular file requires exactly one native hard link")]
    MultipleLinks,
    #[error("regular file is not on the admitted mount")]
    ChangedMount,
    #[error("regular-file metadata changed during observation")]
    Changed,
    #[error("regular-file size cannot be represented")]
    InvalidSize,
    #[error("regular-file observation was cancelled")]
    Cancelled,
    #[error("regular-file observation exceeded its deadline")]
    TimedOut,
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl From<IdentityError> for RegularFileError {
    fn from(error: IdentityError) -> Self {
        match error {
            IdentityError::Io(error) => Self::Io(error),
            IdentityError::Changed => Self::Changed,
            IdentityError::Verification(VerificationError::Cancelled) => Self::Cancelled,
            IdentityError::Verification(VerificationError::TimedOut) => Self::TimedOut,
            IdentityError::UnsupportedNativeIdentity
            | IdentityError::Unrepresentable
            | IdentityError::InvalidName
            | IdentityError::Verification(
                VerificationError::Storage
                | VerificationError::Cycle
                | VerificationError::MissingDependency,
            ) => Self::Unsupported,
        }
    }
}

/// Full native content-change fields; reading may update atime, which is deliberately excluded.
#[derive(Clone)]
pub(crate) struct ChangeStamp {
    metadata: Stat,
    len: u64,
}

impl ChangeStamp {
    fn from_metadata(metadata: Stat) -> Result<Self, RegularFileError> {
        let len = u64::try_from(metadata.st_size).map_err(|_| RegularFileError::InvalidSize)?;
        Ok(Self { metadata, len })
    }

    /// Returns the metadata byte length, without implying complete content acquisition.
    pub(crate) const fn byte_len(&self) -> u64 {
        self.len
    }

    /// Whether the owner may execute the file, which is what Git records
    /// as an executable mode.
    pub(crate) const fn owner_executable(&self) -> bool {
        self.metadata.st_mode & 0o100 != 0
    }

    /// The permission bits, set-id and sticky bits included.
    pub(crate) const fn permissions(&self) -> u32 {
        self.metadata.st_mode & 0o7777
    }

    /// The owner and group.
    pub(crate) const fn ownership(&self) -> (u32, u32) {
        (self.metadata.st_uid, self.metadata.st_gid)
    }

    /// Whether `now` shows the object as a replacement leaves it: exactly
    /// one link fewer, and the same size and modification time.
    pub(crate) fn retired_as(&self, now: &Stat) -> bool {
        now.st_nlink.checked_add(1) == Some(self.metadata.st_nlink)
            && now.st_size == self.metadata.st_size
            && now.st_mtime == self.metadata.st_mtime
            && now.st_mtime_nsec == self.metadata.st_mtime_nsec
    }
}

impl PartialEq for ChangeStamp {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len
            && self.metadata.st_mtime == other.metadata.st_mtime
            && self.metadata.st_mtime_nsec == other.metadata.st_mtime_nsec
            && self.metadata.st_ctime == other.metadata.st_ctime
            && self.metadata.st_ctime_nsec == other.metadata.st_ctime_nsec
            && self.metadata.st_mode == other.metadata.st_mode
    }
}

impl Eq for ChangeStamp {}

/// Observes the live profile without inventing operation controls.
#[cfg(test)]
pub(crate) fn regular_file_stamp(
    fd: &impl AsFd,
    expected: MountIdentity,
) -> Result<ChangeStamp, RegularFileError> {
    regular_file_stamp_controlled(fd, expected, VerificationControl::unbounded())
}

/// Observes regular kind, ext profile, exact mount and one live link under the original controls.
///
/// Original names, parents, metadata-first selection and content acquisition remain the
/// selecting consumer's obligations; a stamp never substitutes for a held object or hash.
pub(in crate::filesystem::identity) fn regular_file_stamp_controlled(
    fd: &impl AsFd,
    expected: MountIdentity,
    control: VerificationControl<'_>,
) -> Result<ChangeStamp, RegularFileError> {
    let metadata = control.query(|| rustix::fs::fstat(fd).map_err(io::Error::from))?;
    require_regular(&metadata)?;
    let before = ChangeStamp::from_metadata(metadata)?;
    require_filesystem(
        control
            .query(|| rustix::fs::fstatfs(fd).map_err(io::Error::from))?
            .f_type,
    )?;
    let native = control.query(|| {
        rustix::fs::statx(
            fd,
            "",
            AtFlags::EMPTY_PATH | AtFlags::SYMLINK_NOFOLLOW,
            StatxFlags::MNT_ID,
        )
        .map_err(io::Error::from)
    })?;
    if mount_identity(&native)? != expected {
        return Err(RegularFileError::ChangedMount);
    }
    finish_stamp(
        &before,
        control.query(|| rustix::fs::fstat(fd).map_err(io::Error::from))?,
    )
}

fn finish_stamp(before: &ChangeStamp, metadata: Stat) -> Result<ChangeStamp, RegularFileError> {
    require_regular(&metadata)?;
    let after = ChangeStamp::from_metadata(metadata)?;
    if before != &after {
        return Err(RegularFileError::Changed);
    }
    Ok(after)
}

const fn require_regular(metadata: &Stat) -> Result<(), RegularFileError> {
    if !matches!(
        FileType::from_raw_mode(metadata.st_mode),
        FileType::RegularFile
    ) {
        return Err(RegularFileError::WrongKind);
    }
    if metadata.st_nlink != 1 {
        return Err(RegularFileError::MultipleLinks);
    }
    Ok(())
}

const fn require_filesystem(magic: FsWord) -> Result<(), RegularFileError> {
    if magic == 0xef53 {
        Ok(())
    } else {
        Err(RegularFileError::Unsupported)
    }
}

const fn mount_identity(metadata: &Statx) -> Result<MountIdentity, RegularFileError> {
    if metadata.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(RegularFileError::Unsupported);
    }
    Ok(MountIdentity {
        id: metadata.stx_mnt_id,
        major: metadata.stx_dev_major,
        minor: metadata.stx_dev_minor,
    })
}

#[cfg(test)]
mod tests;
