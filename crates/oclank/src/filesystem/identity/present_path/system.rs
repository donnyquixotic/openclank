//! Common installation path metadata preserves original selections without program or source authority.

pub(crate) mod catalog;
mod file_profile;
mod frame;

use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use oclank_core::permissions::LiteralCommandSelector;
use rustix::fs::{FileType, FsWord, Stat};
use tokio_util::sync::CancellationToken;

use super::missing::{MissingPath, MissingPathError};
use super::{Collector, KernelTargetError, PresentPath, PresentPathError};
use crate::filesystem::identity::symlink::SymlinkMetadata;
use crate::filesystem::identity::system_directory::{
    SystemDirectoryError, SystemDirectoryMetadata,
};

/// Fixed profile errors never retain supplied paths or unscreened native error payloads.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum SystemPathError {
    #[error("system installation path selection failed: {0}")]
    Present(#[from] PresentPathError),
    #[error("system installation missing path failed: {0}")]
    Missing(#[from] MissingPathError),
    #[error("system installation directory metadata failed: {0}")]
    Directory(#[from] SystemDirectoryError),
    #[error("system installation link is not owned by native UID zero")]
    LinkOwner,
    #[error("system installation executable requires an ext-family regular file")]
    UnsupportedFile,
    #[error("system installation executable requires native UID zero and protected write bits")]
    FileAccess,
    #[error("system installation executable requires execute mode and exactly one native link")]
    FileLinksOrExecute,
    #[error("system installation read profile refuses set-ID executables")]
    SetIdRead,
    #[error("original system installation executable metadata changed")]
    Changed,
    #[error("system installation path metadata query failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("system installation path metadata storage is unavailable")]
    Storage,
}

impl From<io::Error> for SystemPathError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl From<std::collections::TryReserveError> for SystemPathError {
    fn from(_: std::collections::TryReserveError) -> Self {
        Self::Storage
    }
}

enum OriginalPath<'source, 'kernel> {
    Present {
        path: Box<PresentPath<'source, 'kernel>>,
        mode: u32,
    },
    Missing(MissingPath<'source, 'kernel>),
}

impl<'kernel> OriginalPath<'_, 'kernel> {
    fn graph(&self) -> &Collector<'kernel> {
        match self {
            Self::Present { path, .. } => &path.graph,
            Self::Missing(path) => path.graph(),
        }
    }

    fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), SystemPathError> {
        match self {
            Self::Present { path, mode } => {
                path.recheck(deadline, cancel)?;
                if check_file(path, deadline, cancel)? != *mode {
                    return Err(SystemPathError::Changed);
                }
            }
            Self::Missing(path) => path.recheck(deadline, cancel)?,
        }
        Ok(())
    }
}

/// Protected common path metadata, before program association, origin checks or source projection.
///
/// Namespace/root enforcement and original R/W exclusions remain mandatory separate prerequisites.
/// This observation cannot supply a binding, ABI identity, built-in factory or source authority.
pub(crate) struct SystemPathMetadata<'source, 'kernel> {
    original: OriginalPath<'source, 'kernel>,
    directories: Vec<Arc<SystemDirectoryMetadata>>,
}

impl<'source, 'kernel> SystemPathMetadata<'source, 'kernel> {
    /// Collects present or positively absent path metadata; broken aliases and native failures refuse.
    pub(crate) fn open(
        source: LiteralCommandSelector<'source>,
        kernel: &'kernel super::Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, SystemPathError> {
        Self::open_with(
            source,
            kernel,
            deadline,
            cancel,
            || {},
            SymlinkMetadata::owner_uid,
        )
    }

    fn open_with(
        source: LiteralCommandSelector<'source>,
        kernel: &'kernel super::Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
        after_collection: impl FnOnce(),
        link_owner: impl FnMut(&SymlinkMetadata) -> u32,
    ) -> Result<Self, SystemPathError> {
        let original = match PresentPath::open(source, kernel, deadline, cancel) {
            Ok(path) => {
                let mode = check_file(&path, deadline, cancel)?;
                OriginalPath::Present {
                    path: Box::new(path),
                    mode,
                }
            }
            Err(PresentPathError::Endpoint(KernelTargetError::SourceMissing)) => {
                OriginalPath::Missing(MissingPath::open(source, kernel, deadline, cancel)?)
            }
            Err(error) => return Err(error.into()),
        };
        Self::observe_original(
            original,
            deadline,
            cancel,
            after_collection,
            link_owner,
            |directory| SystemDirectoryMetadata::observe(directory, deadline, cancel).map(Arc::new),
        )
    }

    /// Collects independent path facts using the catalog attempt's original selection objects.
    fn open_in_catalog(
        source: LiteralCommandSelector<'source>,
        selections: &mut super::selections::CatalogSelections<'kernel>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, SystemPathError> {
        let original = match PresentPath::open_in_catalog(source, selections, deadline, cancel) {
            Ok(path) => {
                let mode = path.graph.kernel.observe_installation_file(
                    &path,
                    super::VerificationControl::bounded(deadline, cancel),
                )?;
                OriginalPath::Present {
                    path: Box::new(path),
                    mode,
                }
            }
            Err(PresentPathError::Endpoint(KernelTargetError::SourceMissing)) => {
                OriginalPath::Missing(MissingPath::open_in_catalog(
                    source, selections, deadline, cancel,
                )?)
            }
            Err(error) => return Err(error.into()),
        };
        Self::observe_original(
            original,
            deadline,
            cancel,
            || {},
            SymlinkMetadata::owner_uid,
            |directory| {
                selections.system_directory(
                    directory,
                    super::VerificationControl::bounded(deadline, cancel),
                )
            },
        )
    }

    fn observe_original(
        original: OriginalPath<'source, 'kernel>,
        deadline: Instant,
        cancel: &CancellationToken,
        after_collection: impl FnOnce(),
        link_owner: impl FnMut(&SymlinkMetadata) -> u32,
        mut observe_directory: impl FnMut(
            Arc<super::NativeDirectory>,
        )
            -> Result<Arc<SystemDirectoryMetadata>, SystemDirectoryError>,
    ) -> Result<Self, SystemPathError> {
        let graph = original.graph();
        let mut directories = Vec::new();
        for directory in std::iter::once(&graph.root).chain(&graph.directories) {
            directories.try_reserve(1)?;
            directories.push(observe_directory(Arc::clone(directory))?);
        }
        check_links(graph, link_owner)?;
        let selected = Self {
            original,
            directories,
        };
        after_collection();
        selected.recheck(deadline, cancel)?;
        Ok(selected)
    }

    /// Returns the original intended spelling, before credential or origin projection.
    pub(crate) fn source(&self) -> LiteralCommandSelector<'source> {
        match &self.original {
            OriginalPath::Present { path, .. } => path.source(),
            OriginalPath::Missing(path) => path.source(),
        }
    }

    /// Borrows the raw present canonical name; an absent observation keeps only its intended source.
    pub(crate) fn canonical_path(&self) -> Option<&Path> {
        match &self.original {
            OriginalPath::Present { path, .. } => Some(path.canonical_path()),
            OriginalPath::Missing(_) => None,
        }
    }

    /// Adds the read profile's set-ID restriction after rechecking the original metadata.
    pub(crate) fn require_read_safe(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), SystemPathError> {
        self.recheck(deadline, cancel)?;
        match &self.original {
            OriginalPath::Present { mode, .. } if mode & 0o6000 != 0 => {
                Err(SystemPathError::SetIdRead)
            }
            OriginalPath::Present { .. } | OriginalPath::Missing(_) => Ok(()),
        }
    }

    /// Rechecks every original selection and protected fact without replacing observations.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), SystemPathError> {
        self.original.graph().kernel.recheck_system_path(
            self,
            crate::filesystem::identity::native::control::VerificationControl::bounded(
                deadline, cancel,
            ),
        )
    }

    fn recheck_with_directories(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
        mut check: impl FnMut(&SystemDirectoryMetadata) -> Result<(), SystemDirectoryError>,
    ) -> Result<(), SystemPathError> {
        self.original.recheck(deadline, cancel)?;
        for directory in &self.directories {
            check(directory)?;
        }
        check_links(self.original.graph(), SymlinkMetadata::owner_uid)?;
        self.original.recheck(deadline, cancel)
    }
}

fn check_links(
    graph: &Collector<'_>,
    mut owner: impl FnMut(&SymlinkMetadata) -> u32,
) -> Result<(), SystemPathError> {
    for link in &graph.links {
        if owner(&link.metadata) != 0 {
            return Err(SystemPathError::LinkOwner);
        }
    }
    Ok(())
}

fn check_file(
    path: &PresentPath<'_, '_>,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<u32, SystemPathError> {
    check_file_with(path, deadline, cancel, |fd| {
        Ok(rustix::fs::fstat(fd).map_err(io::Error::from)?)
    })
}

fn check_file_with(
    path: &PresentPath<'_, '_>,
    deadline: Instant,
    cancel: &CancellationToken,
    metadata: impl FnOnce(&OwnedFd) -> Result<Stat, SystemPathError>,
) -> Result<u32, SystemPathError> {
    check_file_with_queries(path, deadline, cancel, metadata, |fd| {
        Ok(rustix::fs::fstatfs(fd).map_err(io::Error::from)?.f_type)
    })
}

fn check_file_with_queries(
    path: &PresentPath<'_, '_>,
    deadline: Instant,
    cancel: &CancellationToken,
    metadata: impl FnOnce(&OwnedFd) -> Result<Stat, SystemPathError>,
    filesystem: impl FnOnce(&OwnedFd) -> Result<FsWord, SystemPathError>,
) -> Result<u32, SystemPathError> {
    path.recheck(deadline, cancel)?;
    let fd = path.final_entry.descriptor();
    if filesystem(fd)? != 0xef53 {
        return Err(SystemPathError::UnsupportedFile);
    }
    let metadata = metadata(fd)?;
    require_file_metadata(&metadata)?;
    path.recheck(deadline, cancel)?;
    Ok(metadata.st_mode)
}

const fn require_file_metadata(metadata: &Stat) -> Result<(), SystemPathError> {
    if !matches!(
        FileType::from_raw_mode(metadata.st_mode),
        FileType::RegularFile
    ) {
        return Err(SystemPathError::UnsupportedFile);
    }
    if metadata.st_uid != 0 || metadata.st_mode & 0o022 != 0 {
        return Err(SystemPathError::FileAccess);
    }
    if metadata.st_nlink != 1 || metadata.st_mode & 0o111 == 0 {
        return Err(SystemPathError::FileLinksOrExecute);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
