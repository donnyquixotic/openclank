//! Metadata-first regular selections retain their original name and object before readable reopen.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::time::Instant;

use rustix::fs::{Mode, OFlags};
use tokio_util::sync::CancellationToken;

use super::{ContextDirectory, ContextError, checkpoint};
use crate::filesystem::identity::name_profile::{
    MountIdentity, NameProfileError, directory_mount_controlled,
};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::procfs::{Procfs, ProcfsError};
use crate::filesystem::identity::regular_file::{
    ChangeStamp, RegularFileError, regular_file_stamp_controlled,
};
use crate::filesystem::identity::{IdentityError, VerificationError};

pub(crate) mod content;

/// Why an original regular-file selection cannot release candidate data.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SelectionError {
    #[error("original regular-file selection changed")]
    Changed,
    #[error(transparent)]
    Context(#[from] ContextError),
    #[error(transparent)]
    Name(NameProfileError),
    #[error(transparent)]
    Profile(RegularFileError),
    #[error(transparent)]
    Kernel(ProcfsError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl From<IdentityError> for SelectionError {
    fn from(error: IdentityError) -> Self {
        match error {
            IdentityError::Io(error) => Self::Io(error),
            IdentityError::Verification(VerificationError::Cancelled) => {
                Self::Context(ContextError::Cancelled)
            }
            IdentityError::Verification(VerificationError::TimedOut) => {
                Self::Context(ContextError::TimedOut)
            }
            other => Self::Context(ContextError::Identity(other)),
        }
    }
}

impl From<ProcfsError> for SelectionError {
    fn from(error: ProcfsError) -> Self {
        match error {
            ProcfsError::Cancelled => Self::Context(ContextError::Cancelled),
            ProcfsError::TimedOut => Self::Context(ContextError::TimedOut),
            other => Self::Kernel(other),
        }
    }
}

impl From<NameProfileError> for SelectionError {
    fn from(error: NameProfileError) -> Self {
        match error {
            NameProfileError::Identity(IdentityError::Verification(
                VerificationError::Cancelled,
            )) => Self::Context(ContextError::Cancelled),
            NameProfileError::Identity(IdentityError::Verification(
                VerificationError::TimedOut,
            )) => Self::Context(ContextError::TimedOut),
            other => Self::Name(other),
        }
    }
}

impl From<RegularFileError> for SelectionError {
    fn from(error: RegularFileError) -> Self {
        match error {
            RegularFileError::Cancelled => Self::Context(ContextError::Cancelled),
            RegularFileError::TimedOut => Self::Context(ContextError::TimedOut),
            other => Self::Profile(other),
        }
    }
}

/// An engine-owned metadata descriptor, original parent/name, admitted mount and change stamp.
pub(crate) struct SelectedRegular<'parent, 'root> {
    parent: &'parent ContextDirectory<'root>,
    name: OsString,
    metadata: OwnedFd,
    mount: MountIdentity,
    stamp: ChangeStamp,
}

impl<'root> ContextDirectory<'root> {
    /// Selects only metadata; `None` means excluded, while absence or unacceptable kinds fail.
    pub(crate) fn select_regular(
        &self,
        name: &OsStr,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Option<SelectedRegular<'_, 'root>>, SelectionError> {
        let control = VerificationControl::bounded(deadline, cancel);
        if self.excludes_missing_names([name], deadline, cancel)? {
            return Ok(None);
        }
        let mount = directory_mount_controlled(self.native(), control)?;
        let metadata = control.query(|| select(self, name))?;
        let stamp = regular_file_stamp_controlled(&metadata, mount, control)?;
        let selected = SelectedRegular {
            parent: self,
            name: name.to_owned(),
            metadata,
            mount,
            stamp,
        };
        selected.recheck(deadline, cancel)?;
        Ok(Some(selected))
    }
}

/// A selected object kept beyond its selection: the engine's own metadata
/// descriptor, which keeps the object from being reused while it is held,
/// and the change stamp it had when selected.
pub(crate) struct RetainedRegular {
    metadata: OwnedFd,
    stamp: ChangeStamp,
}

impl RetainedRegular {
    /// Whether the owner could execute the object when it was selected.
    pub(crate) const fn owner_executable(&self) -> bool {
        self.stamp.owner_executable()
    }

    /// The object's permission bits when it was selected.
    pub(crate) const fn permissions(&self) -> u32 {
        self.stamp.permissions()
    }

    /// The object's owner and group when it was selected.
    pub(crate) const fn ownership(&self) -> (u32, u32) {
        self.stamp.ownership()
    }

    pub(in crate::filesystem::identity) const fn metadata(&self) -> &OwnedFd {
        &self.metadata
    }

    pub(in crate::filesystem::identity) const fn stamp(&self) -> &ChangeStamp {
        &self.stamp
    }
}

impl SelectedRegular<'_, '_> {
    /// Returns the original metadata length, without claiming complete content acquisition.
    pub(crate) const fn byte_len(&self) -> u64 {
        self.stamp.byte_len()
    }

    /// The object's permission bits as selected.
    pub(crate) const fn permissions(&self) -> u32 {
        self.stamp.permissions()
    }

    /// Keeps this selection's object and stamp beyond the selection.
    ///
    /// # Errors
    ///
    /// Returns the error of a descriptor the system could not duplicate.
    pub(crate) fn retain(&self) -> io::Result<RetainedRegular> {
        Ok(RetainedRegular {
            metadata: self.metadata.try_clone()?,
            stamp: self.stamp.clone(),
        })
    }

    /// Whether this selection is the `retained` object with its stamp
    /// unchanged. Equal bytes in another object are not the same file.
    pub(crate) fn is_unchanged(
        &self,
        retained: &RetainedRegular,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<bool, SelectionError> {
        if self.stamp != retained.stamp {
            return Ok(false);
        }
        let control = VerificationControl::bounded(deadline, cancel);
        match require_same(&self.metadata, &retained.metadata, control) {
            Ok(()) => Ok(true),
            Err(SelectionError::Changed) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Repeats the full context, original no-follow name/object, profile and initial stamp checks.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), SelectionError> {
        let control = VerificationControl::bounded(deadline, cancel);
        self.parent.recheck(deadline, cancel)?;
        self.recheck_local(control)?;
        self.parent.recheck(deadline, cancel)?;
        checkpoint(deadline, cancel)?;
        Ok(())
    }

    fn recheck_local(&self, control: VerificationControl<'_>) -> Result<(), SelectionError> {
        self.require_stamp(&self.metadata, control)?;
        let named = control.query(|| select(self.parent, &self.name))?;
        require_same(&self.metadata, &named, control)?;
        self.require_stamp(&named, control)
    }

    /// Runs an admitted consumer's acquisition with checks before opening and after its result.
    ///
    /// The consumer supplies its own permission, intent or implicit-input route, bounded reading
    /// and candidate retention. This method alone produces no edit or absence observation.
    pub(crate) fn with_reader<T>(
        &self,
        kernel: &Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
        read: impl FnOnce(&mut File) -> Result<T, SelectionError>,
    ) -> Result<T, SelectionError> {
        let control = VerificationControl::bounded(deadline, cancel);
        let mut readable = kernel.reopen_regular(self, deadline, cancel)?;
        checkpoint(deadline, cancel)?;
        let candidate = read(&mut readable)?;
        self.require_stamp(&readable, control)?;
        require_same(&self.metadata, &readable, control)?;
        self.recheck(deadline, cancel)?;
        kernel.recheck_controlled(control)?;
        checkpoint(deadline, cancel)?;
        Ok(candidate)
    }

    /// Borrows only the engine's retained metadata descriptor for the verified procfs route.
    pub(in crate::filesystem::identity) const fn metadata(&self) -> &OwnedFd {
        &self.metadata
    }

    /// Requires another held descriptor to preserve the selection's original live profile.
    pub(in crate::filesystem::identity) fn require_stamp(
        &self,
        fd: &impl std::os::fd::AsFd,
        control: VerificationControl<'_>,
    ) -> Result<(), SelectionError> {
        if regular_file_stamp_controlled(fd, self.mount, control)? != self.stamp {
            return Err(SelectionError::Changed);
        }
        Ok(())
    }
}

fn select(parent: &ContextDirectory<'_>, name: &OsStr) -> io::Result<OwnedFd> {
    Ok(rustix::fs::openat(
        &parent.native().directory().0,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

/// Compares held device/inode objects without treating equal bytes as identity.
pub(in crate::filesystem::identity) fn require_same(
    first: &impl std::os::fd::AsFd,
    second: &impl std::os::fd::AsFd,
    control: VerificationControl<'_>,
) -> Result<(), SelectionError> {
    let first = control.query(|| rustix::fs::fstat(first).map_err(io::Error::from))?;
    let second = control.query(|| rustix::fs::fstat(second).map_err(io::Error::from))?;
    if first.st_dev != second.st_dev || first.st_ino != second.st_ino {
        return Err(SelectionError::Changed);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
