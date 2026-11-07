//! System-directory metadata is separate from generic identity anchors and complete installation authority.

use std::io;
use std::sync::Arc;
use std::time::Instant;

use rustix::fs::{FileType, Stat};
use tokio_util::sync::CancellationToken;

use super::entry::EntryError;
use super::name_profile::{MountIdentity, NameProfileError, directory_mount_within};
use super::native::NativeDirectory;
use super::native::control::VerificationControl;
use super::native::graph::{self, CheckedDirectories};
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
    #[error("system installation directory observation storage is unavailable")]
    Storage,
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
        Self::observe_controlled_with(
            directory,
            VerificationControl::bounded(deadline, cancel),
            after_observation,
        )
    }

    fn observe_controlled_with(
        directory: Arc<NativeDirectory>,
        control: VerificationControl<'_>,
        after_observation: impl FnOnce(),
    ) -> Result<Self, SystemDirectoryError> {
        let (metadata, mount) =
            observe_facts_controlled(&directory, control, directory_mount_within, || {
                Ok(rustix::fs::fstat(&directory.directory().0).map_err(io::Error::from)?)
            })?;
        let selected = Self {
            directory,
            metadata,
            mount,
        };
        after_observation();
        selected.recheck_controlled(control)?;
        Ok(selected)
    }

    /// Borrows the exact original selection carrying this captured system stamp.
    pub(in crate::filesystem::identity) fn original_directory(&self) -> &NativeDirectory {
        &self.directory
    }

    /// Requires the same original directory, full change stamps, protected access and mount facts.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), SystemDirectoryError> {
        self.recheck_with_query(deadline, cancel, || {
            Ok(rustix::fs::fstat(&self.directory.directory().0).map_err(io::Error::from)?)
        })
    }

    fn recheck_with_query(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
        read_metadata: impl FnMut() -> Result<Stat, SystemDirectoryError>,
    ) -> Result<(), SystemDirectoryError> {
        self.recheck_controlled_with_query(
            VerificationControl::bounded(deadline, cancel),
            read_metadata,
        )
    }

    fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), SystemDirectoryError> {
        self.recheck_controlled_with_query(control, || {
            Ok(rustix::fs::fstat(&self.directory.directory().0).map_err(io::Error::from)?)
        })
    }

    fn recheck_controlled_with_query(
        &self,
        control: VerificationControl<'_>,
        mut read_metadata: impl FnMut() -> Result<Stat, SystemDirectoryError>,
    ) -> Result<(), SystemDirectoryError> {
        graph::verify_controlled(&self.directory, control, |checked| {
            self.recheck_facts(&checked, &mut read_metadata)?;
            self.recheck_facts(&checked, read_metadata)
        })
    }

    /// Requires the original protected facts using this frame's actual identity dependencies.
    pub(in crate::filesystem::identity) fn recheck_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<(), SystemDirectoryError> {
        self.recheck_facts(checked, || {
            Ok(rustix::fs::fstat(&self.directory.directory().0).map_err(io::Error::from)?)
        })
    }

    fn recheck_facts(
        &self,
        checked: &CheckedDirectories<'_, '_>,
        read_metadata: impl FnMut() -> Result<Stat, SystemDirectoryError>,
    ) -> Result<(), SystemDirectoryError> {
        let (metadata, mount) = observe_facts_within(
            checked,
            &self.directory,
            directory_mount_within,
            read_metadata,
        )?;
        if !same_metadata(&self.metadata, &metadata) || self.mount != mount {
            return Err(SystemDirectoryError::Changed);
        }
        checked.checkpoint()?;
        Ok(())
    }
}

#[cfg(test)]
fn observe_facts(
    directory: &NativeDirectory,
    deadline: Instant,
    cancel: &CancellationToken,
    query_mount: impl FnOnce(
        &CheckedDirectories<'_, '_>,
        &NativeDirectory,
    ) -> Result<MountIdentity, NameProfileError>,
) -> Result<(Stat, MountIdentity), SystemDirectoryError> {
    observe_facts_with_metadata(directory, deadline, cancel, query_mount, || {
        Ok(rustix::fs::fstat(&directory.directory().0).map_err(io::Error::from)?)
    })
}

#[cfg(test)]
fn observe_facts_with_metadata(
    directory: &NativeDirectory,
    deadline: Instant,
    cancel: &CancellationToken,
    query_mount: impl FnOnce(
        &CheckedDirectories<'_, '_>,
        &NativeDirectory,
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
        &CheckedDirectories<'_, '_>,
        &NativeDirectory,
    ) -> Result<MountIdentity, NameProfileError>,
    read_metadata: impl FnMut() -> Result<Stat, SystemDirectoryError>,
) -> Result<(Stat, MountIdentity), SystemDirectoryError> {
    graph::verify_controlled(directory, control, |checked| {
        observe_facts_within(&checked, directory, query_mount, read_metadata)
    })
}

fn observe_facts_within(
    checked: &CheckedDirectories<'_, '_>,
    directory: &NativeDirectory,
    query_mount: impl FnOnce(
        &CheckedDirectories<'_, '_>,
        &NativeDirectory,
    ) -> Result<MountIdentity, NameProfileError>,
    mut read_metadata: impl FnMut() -> Result<Stat, SystemDirectoryError>,
) -> Result<(Stat, MountIdentity), SystemDirectoryError> {
    checked.require(directory)?;
    let before = checked.query(&mut read_metadata)?;
    require_metadata(&before)?;
    let mount = query_mount(checked, directory)?;
    checked.checkpoint()?;
    let after = checked.query(read_metadata)?;
    if !same_metadata(&before, &after) {
        return Err(SystemDirectoryError::Changed);
    }
    checked.checkpoint()?;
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

#[cfg(test)]
mod tests;

pub(in crate::filesystem::identity) mod observations;
