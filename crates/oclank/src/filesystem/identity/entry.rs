//! Original child selections retain metadata-only objects and names without resolving final links.

use std::collections::TryReserveError;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use oclank_core::record::MAX_IDENTITY_PATH_BYTES;
use rustix::fs::{FileType, Mode, OFlags, Stat};
use tokio_util::sync::CancellationToken;

use super::IdentityError;
use super::native::control::VerificationControl;
use super::native::{NativeDirectory, require_child_name};
use super::object_metadata::same_metadata;
use super::procfs::Procfs;
use super::procfs::descriptor_name::DescriptorNameError;

pub(crate) mod component;
pub(crate) mod missing;

/// Fixed selection failures retain no supplied names or library error chains.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum EntryError {
    #[error("native entry selection requires one normal component")]
    InvalidName,
    #[error("native directory continuation requires an original directory entry")]
    WrongKind,
    /// An initial lookup failure, without a checked absence observation.
    #[error("initial native child lookup found no entry")]
    ChildMissing,
    #[error("original native entry selection changed")]
    Changed,
    #[error("native parent selection is unsupported or unrepresentable")]
    Parent,
    #[error("native entry query failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("native entry descriptor query failed: {0}")]
    Kernel(DescriptorNameError),
    #[error("native entry name exceeds its byte bound")]
    TooLong,
    #[error("native entry storage is unavailable")]
    Storage,
    #[error("native entry selection was cancelled")]
    Cancelled,
    #[error("native entry selection exceeded its deadline")]
    TimedOut,
}

impl From<io::Error> for EntryError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl From<IdentityError> for EntryError {
    fn from(error: IdentityError) -> Self {
        match error {
            IdentityError::UnsupportedNativeIdentity | IdentityError::Unrepresentable => {
                Self::Parent
            }
            IdentityError::InvalidName => Self::InvalidName,
            IdentityError::Changed => Self::Changed,
            IdentityError::Verification(super::VerificationError::Storage) => Self::Storage,
            IdentityError::Verification(
                super::VerificationError::Cycle | super::VerificationError::MissingDependency,
            ) => Self::Parent,
            IdentityError::Verification(super::VerificationError::Cancelled) => Self::Cancelled,
            IdentityError::Verification(super::VerificationError::TimedOut) => Self::TimedOut,
            IdentityError::Io(error) => Self::from(error),
        }
    }
}

impl From<DescriptorNameError> for EntryError {
    fn from(error: DescriptorNameError) -> Self {
        match error {
            DescriptorNameError::Cancelled => Self::Cancelled,
            DescriptorNameError::TimedOut => Self::TimedOut,
            other => Self::Kernel(other),
        }
    }
}

impl From<TryReserveError> for EntryError {
    fn from(_: TryReserveError) -> Self {
        Self::Storage
    }
}

/// A held entry and its original parent/name, before kind, alias-target or authority decisions.
pub(crate) struct SelectedEntry<'kernel> {
    parent: Arc<NativeDirectory>,
    kernel: &'kernel Procfs,
    name: OsString,
    path: PathBuf,
    descriptor: OwnedFd,
    metadata: Stat,
}

#[derive(Clone, Copy)]
enum LookupStage {
    Initial,
    Recheck,
}

impl NativeDirectory {
    /// Selects one present child without following a final link or opening its body.
    ///
    /// Missing entries are errors. A selected link, including a dangling link, is only an
    /// unresolved entry; resolution, access, namespace and installation proofs remain separate.
    pub(crate) fn select_entry<'kernel>(
        self: &Arc<Self>,
        name: &OsStr,
        kernel: &'kernel Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<SelectedEntry<'kernel>, EntryError> {
        self.select_entry_controlled(name, kernel, VerificationControl::bounded(deadline, cancel))
    }

    fn select_entry_controlled<'kernel>(
        self: &Arc<Self>,
        name: &OsStr,
        kernel: &'kernel Procfs,
        control: VerificationControl<'_>,
    ) -> Result<SelectedEntry<'kernel>, EntryError> {
        control.checkpoint()?;
        require_name(name)?;
        let path = entry_path(self.canonical_path(), name)?;
        let name = copy_bytes(name.as_bytes())?;
        self.recheck_controlled(control)?;
        let descriptor = control.query_owner(|| {
            open_entry(self, &name).map_err(|error| lookup_error(error, LookupStage::Initial))
        })?;
        let metadata = control.query(|| rustix::fs::fstat(&descriptor).map_err(io::Error::from))?;
        let selected = SelectedEntry {
            parent: Arc::clone(self),
            kernel,
            name,
            path,
            descriptor,
            metadata,
        };
        selected.recheck_controlled(
            control,
            || open_entry(&selected.parent, &selected.name),
            || Ok(()),
        )?;
        Ok(selected)
    }
}

impl SelectedEntry<'_> {
    /// Borrows the metadata-only descriptor for a separate kind/access or link-target observation.
    pub(crate) const fn descriptor(&self) -> &OwnedFd {
        &self.descriptor
    }

    /// Borrows the checked parent name plus child, without resolving a final symbolic link.
    pub(crate) fn entry_path(&self) -> &Path {
        &self.path
    }

    /// Reports the original entry kind; every kind still needs its own consumer checks.
    pub(crate) const fn kind(&self) -> FileType {
        FileType::from_raw_mode(self.metadata.st_mode)
    }

    /// Opens a directory anchor only when it agrees with the original no-follow entry observation.
    ///
    /// Retains the original parent graph; it supplies no namespace or installation protection.
    pub(crate) fn open_directory(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Arc<NativeDirectory>, EntryError> {
        self.open_directory_controlled(VerificationControl::bounded(deadline, cancel))
    }

    fn open_directory_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<Arc<NativeDirectory>, EntryError> {
        self.open_directory_with_selection(control, || {
            Ok(self.parent.open_child_controlled(&self.name, control)?)
        })
    }

    #[cfg(test)]
    fn open_directory_with(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
        select: impl FnOnce() -> Result<Arc<NativeDirectory>, EntryError>,
    ) -> Result<Arc<NativeDirectory>, EntryError> {
        self.open_directory_with_selection(VerificationControl::bounded(deadline, cancel), select)
    }

    fn open_directory_with_selection(
        &self,
        control: VerificationControl<'_>,
        select: impl FnOnce() -> Result<Arc<NativeDirectory>, EntryError>,
    ) -> Result<Arc<NativeDirectory>, EntryError> {
        control.checkpoint()?;
        if self.kind() != FileType::Directory {
            return Err(EntryError::WrongKind);
        }
        let recheck =
            || self.recheck_controlled(control, || open_entry(&self.parent, &self.name), || Ok(()));
        recheck()?;
        let directory = select()?;
        self.check_descriptor_controlled(&directory.directory().0, control)?;
        recheck()?;
        directory.recheck_controlled(control)?;
        control.checkpoint()?;
        Ok(directory)
    }

    /// Rechecks the original named entry, held object, full metadata and parent selection.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), EntryError> {
        self.recheck_with(deadline, cancel, || Ok(()))
    }

    fn recheck_with(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
        after_named: impl FnOnce() -> Result<(), EntryError>,
    ) -> Result<(), EntryError> {
        self.recheck_with_query(
            deadline,
            cancel,
            || open_entry(&self.parent, &self.name),
            after_named,
        )
    }

    fn recheck_with_query(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
        select: impl FnOnce() -> rustix::io::Result<OwnedFd>,
        after_named: impl FnOnce() -> Result<(), EntryError>,
    ) -> Result<(), EntryError> {
        self.recheck_controlled(
            VerificationControl::bounded(deadline, cancel),
            select,
            after_named,
        )
    }

    fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
        select: impl FnOnce() -> rustix::io::Result<OwnedFd>,
        after_named: impl FnOnce() -> Result<(), EntryError>,
    ) -> Result<(), EntryError> {
        control.checkpoint()?;
        self.parent.recheck_controlled(control)?;
        self.check_descriptor_controlled(&self.descriptor, control)?;
        let named = control
            .query_owner(|| select().map_err(|error| lookup_error(error, LookupStage::Recheck)))?;
        self.check_descriptor_controlled(&named, control)?;
        after_named()?;
        control.checkpoint()?;
        self.parent.recheck_controlled(control)?;
        self.check_descriptor_controlled(&self.descriptor, control)?;
        Ok(control.checkpoint()?)
    }

    #[cfg(test)]
    fn check_descriptor(
        &self,
        descriptor: &impl AsFd,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), EntryError> {
        self.check_descriptor_controlled(descriptor, VerificationControl::bounded(deadline, cancel))
    }

    fn check_descriptor_controlled(
        &self,
        descriptor: &impl AsFd,
        control: VerificationControl<'_>,
    ) -> Result<(), EntryError> {
        control.checkpoint()?;
        let metadata = control.query(|| rustix::fs::fstat(descriptor).map_err(io::Error::from))?;
        if !same_metadata(&self.metadata, &metadata)
            || self
                .kernel
                .descriptor_name_controlled(descriptor, control)?
                .as_os_str()
                != self.path.as_os_str()
        {
            return Err(EntryError::Changed);
        }
        Ok(control.checkpoint()?)
    }
}

fn open_entry(parent: &NativeDirectory, name: &OsStr) -> rustix::io::Result<OwnedFd> {
    rustix::fs::openat(
        &parent.directory().0,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
}

fn lookup_error(error: rustix::io::Errno, stage: LookupStage) -> EntryError {
    match (error, stage) {
        (rustix::io::Errno::NOENT, LookupStage::Initial) => EntryError::ChildMissing,
        (rustix::io::Errno::NOENT, LookupStage::Recheck) => EntryError::Changed,
        (error, LookupStage::Initial | LookupStage::Recheck) => io::Error::from(error).into(),
    }
}

fn entry_path(parent: &Path, name: &OsStr) -> Result<PathBuf, EntryError> {
    let parent = parent.as_os_str().as_bytes();
    let separator = usize::from(!parent.ends_with(b"/"));
    let length = entry_length(parent, name)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length)?;
    bytes.extend_from_slice(parent);
    if separator != 0 {
        bytes.push(b'/');
    }
    bytes.extend_from_slice(name.as_bytes());
    Ok(PathBuf::from(OsString::from_vec(bytes)))
}

fn entry_length(parent: &[u8], name: &OsStr) -> Result<usize, EntryError> {
    parent
        .len()
        .checked_add(usize::from(!parent.ends_with(b"/")))
        .and_then(|length| length.checked_add(name.len()))
        .filter(|&length| length <= MAX_IDENTITY_PATH_BYTES)
        .ok_or(EntryError::TooLong)
}

fn require_name(name: &OsStr) -> Result<(), EntryError> {
    require_child_name(name)?;
    if name.as_bytes().contains(&0) {
        return Err(EntryError::InvalidName);
    }
    Ok(())
}

fn copy_bytes(bytes: &[u8]) -> Result<OsString, EntryError> {
    let mut owned = Vec::new();
    owned.try_reserve_exact(bytes.len())?;
    owned.extend_from_slice(bytes);
    Ok(OsString::from_vec(owned))
}

fn checkpoint(deadline: Instant, cancel: &CancellationToken) -> Result<(), EntryError> {
    if cancel.is_cancelled() {
        Err(EntryError::Cancelled)
    } else if Instant::now() >= deadline {
        Err(EntryError::TimedOut)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
