//! Held regular-file metadata and effective execute access supply facts without namespace authority.

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsFd, AsRawFd, RawFd};
use std::time::Instant;

use nix::fcntl::AtFlags;
use nix::unistd::AccessFlags;
use rustix::fs::{FileType, Stat};
use tokio_util::sync::CancellationToken;

use super::native::control::VerificationControl;
use super::object_metadata::same_metadata;
use super::{IdentityError, VerificationError};

/// Fixed failures preserve native error kinds without names or library error chains.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum ExecutableMetadataError {
    #[error("executable metadata requires a held regular file")]
    WrongKind,
    #[error("held executable metadata changed")]
    Changed,
    #[error("executable metadata query failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("executable metadata query was cancelled")]
    Cancelled,
    #[error("executable metadata query exceeded its deadline")]
    TimedOut,
}

impl From<io::Error> for ExecutableMetadataError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl From<IdentityError> for ExecutableMetadataError {
    fn from(error: IdentityError) -> Self {
        match error {
            IdentityError::Io(error) => Self::from(error),
            IdentityError::Verification(VerificationError::Cancelled) => Self::Cancelled,
            IdentityError::Verification(VerificationError::TimedOut) => Self::TimedOut,
            IdentityError::UnsupportedNativeIdentity
            | IdentityError::Unrepresentable
            | IdentityError::InvalidName
            | IdentityError::Changed
            | IdentityError::Verification(
                VerificationError::Storage
                | VerificationError::Cycle
                | VerificationError::MissingDependency,
            ) => Self::Changed,
        }
    }
}

/// Original regular-file metadata bracketing one effective execute-access query.
///
/// The caller retains the original metadata descriptor. Namespace/name/canonical agreement,
/// filesystem enforcement, installation profiles and command admission remain unchecked.
pub(crate) struct ExecutableMetadata {
    metadata: Stat,
}

impl ExecutableMetadata {
    /// Observes a held regular file without opening or reading its body.
    ///
    /// Queries kernel execute access on this descriptor using effective IDs. Native errors
    /// refuse; there is no permission-bit guess or alternative pathname fallback.
    pub(crate) fn observe(
        fd: &impl AsFd,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, ExecutableMetadataError> {
        observe_metadata(
            || Ok(rustix::fs::fstat(fd).map_err(io::Error::from)?),
            || {
                execute_access(fd, |fd, path, access, flags| {
                    nix::unistd::faccessat(Some(fd), path, access, flags)
                })
            },
            || checkpoint(deadline, cancel),
        )
    }

    /// Requires current metadata/access to agree with this retained snapshot without rebasing it.
    pub(crate) fn recheck(
        &self,
        fd: &impl AsFd,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), ExecutableMetadataError> {
        if *self != Self::observe(fd, deadline, cancel)? {
            return Err(ExecutableMetadataError::Changed);
        }
        Ok(())
    }

    /// Observes all three native queries using the enclosing operation's original controls.
    pub(in crate::filesystem::identity) fn observe_controlled(
        fd: &impl AsFd,
        control: VerificationControl<'_>,
    ) -> Result<Self, ExecutableMetadataError> {
        observe_metadata(
            || Ok(control.query(|| rustix::fs::fstat(fd).map_err(io::Error::from))?),
            || {
                control.query_owner(|| {
                    execute_access(fd, |fd, path, access, flags| {
                        nix::unistd::faccessat(Some(fd), path, access, flags)
                    })
                })
            },
            || Ok(control.checkpoint()?),
        )
    }

    /// Compares fresh metadata and effective access without adopting another snapshot.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        fd: &impl AsFd,
        control: VerificationControl<'_>,
    ) -> Result<(), ExecutableMetadataError> {
        if *self != Self::observe_controlled(fd, control)? {
            return Err(ExecutableMetadataError::Changed);
        }
        Ok(())
    }

    /// Returns full native mode bits, including the regular-file kind.
    pub(crate) const fn mode(&self) -> u32 {
        self.metadata.st_mode
    }

    /// Returns the reported owner UID without asserting namespace or root-administrator trust.
    pub(crate) const fn owner_uid(&self) -> u32 {
        self.metadata.st_uid
    }

    /// Returns the reported group ID without asserting protection or membership.
    pub(crate) const fn owner_gid(&self) -> u32 {
        self.metadata.st_gid
    }

    /// Tests the installation profile's single-link predicate without imposing it on user selectors.
    pub(crate) const fn single_link(&self) -> bool {
        self.metadata.st_nlink == 1
    }
}

impl PartialEq for ExecutableMetadata {
    fn eq(&self, other: &Self) -> bool {
        same_metadata(&self.metadata, &other.metadata)
    }
}

impl Eq for ExecutableMetadata {}

fn execute_access(
    fd: &impl AsFd,
    query: impl FnOnce(RawFd, &CStr, AccessFlags, AtFlags) -> nix::Result<()>,
) -> Result<(), ExecutableMetadataError> {
    Ok(query(
        fd.as_fd().as_raw_fd(),
        c"",
        AccessFlags::X_OK,
        AtFlags::AT_EMPTY_PATH | AtFlags::AT_EACCESS,
    )
    .map_err(io::Error::from)?)
}

fn observe_metadata(
    mut read: impl FnMut() -> Result<Stat, ExecutableMetadataError>,
    access: impl FnOnce() -> Result<(), ExecutableMetadataError>,
    mut checkpoint: impl FnMut() -> Result<(), ExecutableMetadataError>,
) -> Result<ExecutableMetadata, ExecutableMetadataError> {
    checkpoint()?;
    let before = ExecutableMetadata { metadata: read()? };
    if FileType::from_raw_mode(before.mode()) != FileType::RegularFile {
        return Err(ExecutableMetadataError::WrongKind);
    }
    checkpoint()?;
    access()?;
    checkpoint()?;
    let after = ExecutableMetadata { metadata: read()? };
    if before != after {
        return Err(ExecutableMetadataError::Changed);
    }
    checkpoint()?;
    Ok(before)
}

fn checkpoint(
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(), ExecutableMetadataError> {
    if cancel.is_cancelled() {
        Err(ExecutableMetadataError::Cancelled)
    } else if Instant::now() >= deadline {
        Err(ExecutableMetadataError::TimedOut)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
