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

pub(crate) mod descriptor_name;
mod native;
mod repository;
use native::{directory, mount, regular, same_object};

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
        Self::from_root(Self::root()?)
    }

    fn root() -> Result<Dir, ProcfsError> {
        Ok(directory_open::ambient(Path::new("/proc"))?.0)
    }

    fn from_root(root: Dir) -> Result<Self, ProcfsError> {
        let mount = mount(&root)?;
        directory(&root, mount)?;
        let process = directory_open::followed_child(&root, OsStr::new("self"))?;
        directory(&process, mount)?;
        let descriptors = directory_open::nofollow_child(&process, OsStr::new("fd"))?;
        directory(&descriptors, mount)?;
        let result = Self {
            root,
            process,
            descriptors,
            mount,
        };
        result.recheck()?;
        Ok(result)
    }

    /// Rechecks each held object against its original fixed kernel selection and mount.
    pub(crate) fn recheck(&self) -> Result<(), ProcfsError> {
        directory(&self.root, self.mount)?;
        let root = Self::root()?;
        directory(&root, self.mount)?;
        same_object(&self.root, &root)?;
        directory(&self.process, self.mount)?;
        let process = directory_open::followed_child(&self.root, OsStr::new("self"))?;
        directory(&process, self.mount)?;
        same_object(&self.process, &process)?;
        directory(&self.descriptors, self.mount)?;
        let descriptors = directory_open::nofollow_child(&self.process, OsStr::new("fd"))?;
        directory(&descriptors, self.mount)?;
        same_object(&self.descriptors, &descriptors)
    }

    /// Opens a fresh kernel view on every call and checks its complete bounded-buffer stream.
    /// The caller supplies its existing operation deadline and cancellation token.
    pub(crate) fn read_table(
        &self,
        wanted: MountIdentity,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<MountEntry, ProcfsError> {
        self.read_checked(wanted, || {
            if cancel.is_cancelled() {
                Err(ProcfsError::Cancelled)
            } else if Instant::now() >= deadline {
                Err(ProcfsError::TimedOut)
            } else {
                Ok(())
            }
        })
    }

    fn read_checked(
        &self,
        wanted: MountIdentity,
        mut checkpoint: impl FnMut() -> Result<(), ProcfsError>,
    ) -> Result<MountEntry, ProcfsError> {
        checkpoint()?;
        let mut source = self.open_evidence()?;
        checkpoint()?;
        let entry = read_complete_table(&mut source.readable, wanted, &mut checkpoint)?;
        self.recheck_evidence(&source)?;
        checkpoint()?;
        Ok(entry)
    }

    fn select_evidence(&self) -> Result<OwnedFd, ProcfsError> {
        let metadata = rustix::fs::openat(
            &self.process,
            "mountinfo",
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        regular(&metadata, self.mount)?;
        Ok(metadata)
    }

    fn open_evidence(&self) -> Result<EvidenceFile, ProcfsError> {
        self.recheck()?;
        let metadata = self.select_evidence()?;
        self.recheck()?;
        let readable = rustix::fs::openat(
            &self.descriptors,
            rustix::path::DecInt::from_fd(&metadata).as_str(),
            OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from)?;
        regular(&readable, self.mount)?;
        same_object(&metadata, &readable)?;
        let result = EvidenceFile {
            metadata,
            readable: File::from(readable),
        };
        self.recheck_evidence(&result)?;
        Ok(result)
    }

    fn recheck_evidence(&self, source: &EvidenceFile) -> Result<(), ProcfsError> {
        self.recheck()?;
        regular(&source.metadata, self.mount)?;
        regular(&source.readable, self.mount)?;
        same_object(&source.metadata, &source.readable)?;
        same_object(&source.metadata, &self.select_evidence()?)?;
        self.recheck()
    }
}

fn read_complete_table(
    reader: &mut impl Read,
    wanted: MountIdentity,
    checkpoint: &mut impl FnMut() -> Result<(), ProcfsError>,
) -> Result<MountEntry, ProcfsError> {
    let mut query = MountTableQuery::new(wanted);
    let mut buffer = [0; 8192];
    loop {
        checkpoint()?;
        let len = reader.read(&mut buffer)?;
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
