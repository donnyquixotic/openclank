//! Verified invocation-owned procfs objects supply fresh complete mount-table data.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::Instant;

use cap_std::fs::Dir;
use rustix::fs::{Mode, OFlags};
use tokio_util::sync::CancellationToken;

use super::directory_open;
use super::mount_table::{MountEntry, MountTableError, MountTableQuery};
use super::name_profile::MountIdentity;
use super::native::control::VerificationControl;
use super::{IdentityError, VerificationError};

pub(crate) mod descriptor_name;
pub(super) mod entry;
mod native;
mod repository;
mod table;
#[cfg(test)]
use native::{directory, regular, same_object};

/// Why current kernel mount evidence cannot be acquired without exposing source data.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ProcfsError {
    #[error("invocation procfs evidence is unsupported")]
    Unsupported,
    #[error("original invocation procfs evidence changed")]
    Changed,
    #[error("invocation procfs evidence has the wrong object kind")]
    WrongKind,
    #[error("kernel evidence acquisition was cancelled")]
    Cancelled,
    #[error("kernel evidence acquisition exceeded its deadline")]
    TimedOut,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Table(#[from] MountTableError),
}

impl From<IdentityError> for ProcfsError {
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

/// Retained original procfs root, actual invocation directory and owned-descriptor directory.
pub(crate) struct Procfs {
    root: Dir,
    process: Dir,
    descriptors: Dir,
    mount: MountIdentity,
}

struct EvidenceFile {
    metadata: OwnedFd,
    readable: File,
}

impl Procfs {
    /// Selects only the kernel's current invocation route, without a caller PID/path override.
    pub(crate) fn open() -> Result<Self, ProcfsError> {
        Self::open_controlled(VerificationControl::unbounded())
    }

    /// Captures the fixed invocation route under the operation's original controls.
    pub(super) fn open_controlled(control: VerificationControl<'_>) -> Result<Self, ProcfsError> {
        Self::from_root_controlled(control.query_owner(Self::root)?, control)
    }

    fn root() -> Result<Dir, ProcfsError> {
        Ok(directory_open::ambient(Path::new("/proc"))?.0)
    }

    #[cfg(test)]
    fn from_root(root: Dir) -> Result<Self, ProcfsError> {
        Self::from_root_controlled(root, VerificationControl::unbounded())
    }

    fn from_root_controlled(
        root: Dir,
        control: VerificationControl<'_>,
    ) -> Result<Self, ProcfsError> {
        let mount = native::mount_controlled(&root, control)?;
        native::directory_controlled(&root, mount, control)?;
        let process =
            control.query(|| directory_open::followed_child(&root, OsStr::new("self")))?;
        native::directory_controlled(&process, mount, control)?;
        let descriptors =
            control.query(|| directory_open::nofollow_child(&process, OsStr::new("fd")))?;
        native::directory_controlled(&descriptors, mount, control)?;
        let result = Self {
            root,
            process,
            descriptors,
            mount,
        };
        result.recheck_controlled(control)?;
        Ok(result)
    }

    /// Rechecks each held object against its original fixed kernel selection and mount.
    pub(crate) fn recheck(&self) -> Result<(), ProcfsError> {
        self.recheck_controlled(VerificationControl::unbounded())
    }

    /// Rechecks every original kernel object using the operation's original controls.
    pub(super) fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), ProcfsError> {
        native::directory_controlled(&self.root, self.mount, control)?;
        let root = control.query_owner(Self::root)?;
        native::directory_controlled(&root, self.mount, control)?;
        native::same_object_controlled(&self.root, &root, control)?;
        native::directory_controlled(&self.process, self.mount, control)?;
        let process =
            control.query(|| directory_open::followed_child(&self.root, OsStr::new("self")))?;
        native::directory_controlled(&process, self.mount, control)?;
        native::same_object_controlled(&self.process, &process, control)?;
        native::directory_controlled(&self.descriptors, self.mount, control)?;
        let descriptors =
            control.query(|| directory_open::nofollow_child(&self.process, OsStr::new("fd")))?;
        native::directory_controlled(&descriptors, self.mount, control)?;
        native::same_object_controlled(&self.descriptors, &descriptors, control)
    }

    /// Opens a fresh kernel view on every call and checks its complete bounded-buffer stream.
    /// The caller supplies its existing operation deadline and cancellation token.
    pub(crate) fn read_table(
        &self,
        wanted: MountIdentity,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<MountEntry, ProcfsError> {
        let control = VerificationControl::bounded(deadline, cancel);
        table::read(self, wanted, control)
    }

    fn read_checked(
        &self,
        wanted: MountIdentity,
        checkpoint: impl FnMut() -> Result<(), ProcfsError>,
    ) -> Result<MountEntry, ProcfsError> {
        self.read_checked_controlled(wanted, VerificationControl::unbounded(), checkpoint)
    }

    fn read_checked_controlled(
        &self,
        wanted: MountIdentity,
        control: VerificationControl<'_>,
        mut checkpoint: impl FnMut() -> Result<(), ProcfsError>,
    ) -> Result<MountEntry, ProcfsError> {
        checkpoint()?;
        control.checkpoint()?;
        let mut source = self.open_evidence_controlled(control)?;
        checkpoint()?;
        let entry =
            read_complete_table_controlled(&mut source.readable, wanted, control, &mut checkpoint)?;
        self.recheck_evidence_controlled(&source, control)?;
        checkpoint()?;
        control.checkpoint()?;
        Ok(entry)
    }

    fn select_evidence(&self, control: VerificationControl<'_>) -> Result<OwnedFd, ProcfsError> {
        let metadata = control.query(|| {
            rustix::fs::openat(
                &self.process,
                "mountinfo",
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)
        })?;
        native::regular_controlled(&metadata, self.mount, control)?;
        Ok(metadata)
    }

    fn open_evidence(&self) -> Result<EvidenceFile, ProcfsError> {
        self.open_evidence_controlled(VerificationControl::unbounded())
    }

    fn open_evidence_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<EvidenceFile, ProcfsError> {
        self.recheck_controlled(control)?;
        let metadata = self.select_evidence(control)?;
        self.recheck_controlled(control)?;
        let result = self.reopen_evidence(metadata, control)?;
        self.recheck_evidence_controlled(&result, control)?;
        Ok(result)
    }

    fn reopen_evidence(
        &self,
        metadata: OwnedFd,
        control: VerificationControl<'_>,
    ) -> Result<EvidenceFile, ProcfsError> {
        let readable = control.query(|| {
            rustix::fs::openat(
                &self.descriptors,
                rustix::path::DecInt::from_fd(&metadata).as_str(),
                OFlags::RDONLY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io::Error::from)
        })?;
        native::regular_controlled(&readable, self.mount, control)?;
        native::same_object_controlled(&metadata, &readable, control)?;
        Ok(EvidenceFile {
            metadata,
            readable: File::from(readable),
        })
    }

    fn recheck_evidence(&self, source: &EvidenceFile) -> Result<(), ProcfsError> {
        self.recheck_evidence_controlled(source, VerificationControl::unbounded())
    }

    fn recheck_evidence_controlled(
        &self,
        source: &EvidenceFile,
        control: VerificationControl<'_>,
    ) -> Result<(), ProcfsError> {
        self.recheck_controlled(control)?;
        self.recheck_file(source, control)?;
        self.recheck_controlled(control)
    }

    fn recheck_file(
        &self,
        source: &EvidenceFile,
        control: VerificationControl<'_>,
    ) -> Result<(), ProcfsError> {
        native::regular_controlled(&source.metadata, self.mount, control)?;
        native::regular_controlled(&source.readable, self.mount, control)?;
        native::same_object_controlled(&source.metadata, &source.readable, control)?;
        native::same_object_controlled(&source.metadata, &self.select_evidence(control)?, control)
    }
}

fn read_complete_table(
    reader: &mut impl Read,
    wanted: MountIdentity,
    checkpoint: &mut impl FnMut() -> Result<(), ProcfsError>,
) -> Result<MountEntry, ProcfsError> {
    read_complete_table_controlled(reader, wanted, VerificationControl::unbounded(), checkpoint)
}

fn read_complete_table_controlled(
    reader: &mut impl Read,
    wanted: MountIdentity,
    control: VerificationControl<'_>,
    checkpoint: &mut impl FnMut() -> Result<(), ProcfsError>,
) -> Result<MountEntry, ProcfsError> {
    let mut query = MountTableQuery::new(wanted);
    let mut buffer = [0; 8192];
    loop {
        checkpoint()?;
        let len = control.query(|| reader.read(&mut buffer))?;
        checkpoint()?;
        if len == 0 {
            break;
        }
        query.push(&buffer[..len])?;
    }
    Ok(query.finish()?)
}

#[cfg(test)]
mod tests;
