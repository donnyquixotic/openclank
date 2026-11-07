//! Original symlink metadata and native target bytes remain separate from alias resolution and authority.

use std::collections::TryReserveError;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStringExt;
use std::time::Instant;

use oclank_core::record::MAX_IDENTITY_PATH_BYTES;
use rustix::fs::{FileType, Stat};
use tokio_util::sync::CancellationToken;

use super::native::control::VerificationControl;
use super::object_metadata::same_metadata;
use super::{IdentityError, VerificationError};

/// Fixed failures never retain native path text or a library error chain.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum SymlinkMetadataError {
    #[error("symlink metadata requires a held symbolic link")]
    WrongKind,
    #[error("original symlink metadata or target changed")]
    Changed,
    #[error("native symlink query failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("native symlink target is empty or contains NUL")]
    InvalidTarget,
    #[error("native symlink target exceeds its byte bound")]
    TooLong,
    #[error("symlink metadata storage is unavailable")]
    Storage,
    #[error("symlink metadata query was cancelled")]
    Cancelled,
    #[error("symlink metadata query exceeded its deadline")]
    TimedOut,
}

impl From<io::Error> for SymlinkMetadataError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl From<IdentityError> for SymlinkMetadataError {
    fn from(error: IdentityError) -> Self {
        match error {
            IdentityError::Io(error) => Self::from(error),
            IdentityError::Verification(VerificationError::Cancelled) => Self::Cancelled,
            IdentityError::Verification(VerificationError::TimedOut) => Self::TimedOut,
            IdentityError::Verification(VerificationError::Storage) => Self::Storage,
            IdentityError::UnsupportedNativeIdentity
            | IdentityError::Unrepresentable
            | IdentityError::InvalidName
            | IdentityError::Changed
            | IdentityError::Verification(
                VerificationError::Cycle | VerificationError::MissingDependency,
            ) => Self::Changed,
        }
    }
}

impl From<TryReserveError> for SymlinkMetadataError {
    fn from(_: TryReserveError) -> Self {
        Self::Storage
    }
}

/// Retained original link facts without following, normalizing or trusting the target.
///
/// The caller retains the original metadata descriptor and separately checks its selected
/// parent/name, native filesystem/ownership enforcement, resolution and installation profile.
pub(crate) struct SymlinkMetadata {
    metadata: Stat,
    target: OsString,
}

impl SymlinkMetadata {
    /// Reads only an original held symbolic link's metadata and bounded native target bytes.
    ///
    /// Relative, dot/dot-dot and non-UTF-8 targets remain unchanged for native resolution.
    /// No result proves target presence, canonical identity, protection or command admission.
    pub(crate) fn observe(
        fd: &impl AsFd,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, SymlinkMetadataError> {
        observe_metadata(
            || Ok(rustix::fs::fstat(fd).map_err(io::Error::from)?),
            || {
                read_target(|buffer| {
                    Ok(rustix::fs::readlinkat_raw(fd, c"", buffer).map_err(io::Error::from)?)
                })
            },
            || checkpoint(deadline, cancel),
        )
    }

    /// Requires the original object metadata and exact target bytes, without adopting a new link.
    pub(crate) fn recheck(
        &self,
        fd: &impl AsFd,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), SymlinkMetadataError> {
        let current = Self::observe(fd, deadline, cancel)?;
        if !same_metadata(&self.metadata, &current.metadata) || self.target != current.target {
            return Err(SymlinkMetadataError::Changed);
        }
        Ok(())
    }

    /// Rechecks exact original link bytes and metadata under the enclosing operation's controls.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        fd: &impl AsFd,
        control: VerificationControl<'_>,
    ) -> Result<(), SymlinkMetadataError> {
        let current = observe_metadata(
            || Ok(control.query(|| rustix::fs::fstat(fd).map_err(io::Error::from))?),
            || {
                read_target(|buffer| {
                    Ok(control.query(|| {
                        rustix::fs::readlinkat_raw(fd, c"", buffer).map_err(io::Error::from)
                    })?)
                })
            },
            || Ok(control.checkpoint()?),
        )?;
        if !same_metadata(&self.metadata, &current.metadata) || self.target != current.target {
            return Err(SymlinkMetadataError::Changed);
        }
        Ok(())
    }

    /// Borrows the exact native link value, without interpreting it as source-selector syntax.
    pub(crate) fn target(&self) -> &OsStr {
        &self.target
    }

    /// Returns reported UID data without asserting namespace or root-administrator trust.
    pub(crate) const fn owner_uid(&self) -> u32 {
        self.metadata.st_uid
    }
}

fn observe_metadata(
    mut read: impl FnMut() -> Result<Stat, SymlinkMetadataError>,
    target: impl FnOnce() -> Result<OsString, SymlinkMetadataError>,
    mut checkpoint: impl FnMut() -> Result<(), SymlinkMetadataError>,
) -> Result<SymlinkMetadata, SymlinkMetadataError> {
    checkpoint()?;
    let before = read()?;
    if FileType::from_raw_mode(before.st_mode) != FileType::Symlink {
        return Err(SymlinkMetadataError::WrongKind);
    }
    checkpoint()?;
    let target = target()?;
    checkpoint()?;
    let after = read()?;
    if !same_metadata(&before, &after) {
        return Err(SymlinkMetadataError::Changed);
    }
    checkpoint()?;
    Ok(SymlinkMetadata {
        metadata: before,
        target,
    })
}

fn read_target(
    read: impl FnOnce(&mut [u8]) -> Result<usize, SymlinkMetadataError>,
) -> Result<OsString, SymlinkMetadataError> {
    let mut buffer = [0; MAX_IDENTITY_PATH_BYTES + 1];
    let length = read(&mut buffer)?;
    let bytes = buffer.get(..length).ok_or(SymlinkMetadataError::TooLong)?;
    if bytes.len() > MAX_IDENTITY_PATH_BYTES {
        return Err(SymlinkMetadataError::TooLong);
    }
    if bytes.is_empty() || bytes.contains(&0) {
        return Err(SymlinkMetadataError::InvalidTarget);
    }
    let mut owned = Vec::new();
    owned.try_reserve_exact(bytes.len())?;
    owned.extend_from_slice(bytes);
    Ok(OsString::from_vec(owned))
}

fn checkpoint(deadline: Instant, cancel: &CancellationToken) -> Result<(), SymlinkMetadataError> {
    if cancel.is_cancelled() {
        Err(SymlinkMetadataError::Cancelled)
    } else if Instant::now() >= deadline {
        Err(SymlinkMetadataError::TimedOut)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
