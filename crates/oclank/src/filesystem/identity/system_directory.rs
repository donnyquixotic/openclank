//! System-directory metadata is separate from generic identity anchors and complete installation authority.

use std::io;
use std::sync::Arc;
use std::time::Instant;

use rustix::fs::{FileType, Stat};
use tokio_util::sync::CancellationToken;

use super::entry::EntryError;
use super::name_profile::{MountIdentity, NameProfileError, directory_mount_controlled};
use super::native::NativeDirectory;
use super::native::control::VerificationControl;
use super::object_metadata::same_metadata;

/// Fixed failures retain no native names or unscreened library error chains.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum SystemDirectoryError {
    #[error("system installation metadata requires a directory")]
    WrongKind,
    #[error("system installation directory is not owned by native UID zero")]
    WrongOwner,
    #[error("system installation directory permits non-owner writes")]
    InsecureAccess,
    #[error("original system installation directory metadata or mount changed")]
    Changed,
    #[error("system installation directory name or filesystem profile is unsupported")]
    Unsupported,
    #[error("system installation directory query failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("system installation directory selection failed: {0}")]
    Entry(EntryError),
    #[error("system installation directory observation was cancelled")]
    Cancelled,
    #[error("system installation directory observation exceeded its deadline")]
    TimedOut,
}

impl From<io::Error> for SystemDirectoryError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl From<super::IdentityError> for SystemDirectoryError {
    fn from(error: super::IdentityError) -> Self {
        match error {
            super::IdentityError::Verification(super::VerificationError::Cancelled) => {
                Self::Cancelled
            }
            super::IdentityError::Verification(super::VerificationError::TimedOut) => {
                Self::TimedOut
            }
            other => Self::Entry(other.into()),
        }
    }
}

impl From<NameProfileError> for SystemDirectoryError {
    fn from(error: NameProfileError) -> Self {
        match error {
            NameProfileError::Unsupported => Self::Unsupported,
            NameProfileError::Changed => Self::Changed,
            NameProfileError::WrongKind => Self::WrongKind,
            NameProfileError::Identity(error) => error.into(),
            NameProfileError::Io(error) => error.into(),
        }
    }
}

/// Original protected directory metadata and supported name/mount facts for an installation walk.
///
/// Native UID zero and non-owner write restrictions apply within the trusted native namespace
/// assumptions. Original namespace/root, origin and repository exclusions, every other selected
/// object and program association remain separate prerequisites of installation authority.
pub(crate) struct SystemDirectoryMetadata {
    directory: Arc<NativeDirectory>,
    metadata: Stat,
    mount: MountIdentity,
}

impl SystemDirectoryMetadata {
    /// Observes a held ext-family, byte-exact directory with native UID zero and protected mode.
    pub(crate) fn observe(
        directory: Arc<NativeDirectory>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, SystemDirectoryError> {
        Self::observe_with(directory, deadline, cancel, || {})
    }

    fn observe_with(
        directory: Arc<NativeDirectory>,
        deadline: Instant,
        cancel: &CancellationToken,
        after_observation: impl FnOnce(),
    ) -> Result<Self, SystemDirectoryError> {
        let (metadata, mount) =
            observe_facts(&directory, deadline, cancel, directory_mount_controlled)?;
        let selected = Self {
            directory,
            metadata,
            mount,
        };
        after_observation();
        selected.recheck(deadline, cancel)?;
        Ok(selected)
    }

    /// Requires the same original directory, full change stamps, protected access and mount facts.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), SystemDirectoryError> {
        let (metadata, mount) = observe_facts(
            &self.directory,
            deadline,
            cancel,
            directory_mount_controlled,
        )?;
        if !same_metadata(&self.metadata, &metadata) || self.mount != mount {
            return Err(SystemDirectoryError::Changed);
        }
        checkpoint(deadline, cancel)
    }
}

fn observe_facts(
    directory: &NativeDirectory,
    deadline: Instant,
    cancel: &CancellationToken,
    query_mount: impl FnOnce(
        &NativeDirectory,
        VerificationControl<'_>,
    ) -> Result<MountIdentity, NameProfileError>,
) -> Result<(Stat, MountIdentity), SystemDirectoryError> {
    observe_facts_with_metadata(directory, deadline, cancel, query_mount, || {
        Ok(rustix::fs::fstat(&directory.directory().0).map_err(io::Error::from)?)
    })
}

fn observe_facts_with_metadata(
    directory: &NativeDirectory,
    deadline: Instant,
    cancel: &CancellationToken,
    query_mount: impl FnOnce(
        &NativeDirectory,
        VerificationControl<'_>,
    ) -> Result<MountIdentity, NameProfileError>,
    read_metadata: impl FnMut() -> Result<Stat, SystemDirectoryError>,
) -> Result<(Stat, MountIdentity), SystemDirectoryError> {
    observe_facts_controlled(
        directory,
        VerificationControl::bounded(deadline, cancel),
        query_mount,
        read_metadata,
    )
}

fn observe_facts_controlled(
    directory: &NativeDirectory,
    control: VerificationControl<'_>,
    query_mount: impl FnOnce(
        &NativeDirectory,
        VerificationControl<'_>,
    ) -> Result<MountIdentity, NameProfileError>,
    mut read_metadata: impl FnMut() -> Result<Stat, SystemDirectoryError>,
) -> Result<(Stat, MountIdentity), SystemDirectoryError> {
    control.checkpoint()?;
    directory.recheck_controlled(control)?;
    control.checkpoint()?;
    let before = control.query_owner(&mut read_metadata)?;
    require_metadata(&before)?;
    let mount = query_mount(directory, control)?;
    control.checkpoint()?;
    let after = control.query_owner(read_metadata)?;
    if !same_metadata(&before, &after) {
        return Err(SystemDirectoryError::Changed);
    }
    directory.recheck_controlled(control)?;
    control.checkpoint()?;
    Ok((before, mount))
}

const fn require_metadata(metadata: &Stat) -> Result<(), SystemDirectoryError> {
    if !matches!(
        FileType::from_raw_mode(metadata.st_mode),
        FileType::Directory
    ) {
        return Err(SystemDirectoryError::WrongKind);
    }
    if metadata.st_uid != 0 {
        return Err(SystemDirectoryError::WrongOwner);
    }
    if metadata.st_mode & 0o022 != 0 {
        return Err(SystemDirectoryError::InsecureAccess);
    }
    Ok(())
}

fn checkpoint(deadline: Instant, cancel: &CancellationToken) -> Result<(), SystemDirectoryError> {
    if cancel.is_cancelled() {
        Err(SystemDirectoryError::Cancelled)
    } else if Instant::now() >= deadline {
        Err(SystemDirectoryError::TimedOut)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
