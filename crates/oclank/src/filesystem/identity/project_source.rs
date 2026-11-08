//! Project configuration retains confined original bytes or its precise missing component.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::Path;
use std::sync::Arc;

use super::native::NativeDirectory;
use super::outside::source_snapshot::MAX_SOURCE_BYTES;
use super::{DirectoryIdentity, IdentityError, same_file};

/// Why untrusted project configuration cannot retain its original observation.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ProjectSourceError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("project source component is a symlink or has the wrong kind")]
    WrongKindOrSymlink,
    #[error("original project source observation changed")]
    Changed,
    #[error("raw project source exceeds 1 MiB")]
    TooLarge,
}

#[derive(Clone, Copy)]
enum Component {
    Directory,
    File,
}

impl Component {
    const fn name(self) -> &'static str {
        match self {
            Self::Directory => ".oclank",
            Self::File => "config.toml",
        }
    }
}

enum Observation {
    Present {
        parent: Arc<NativeDirectory>,
        file: File,
        bytes: Vec<u8>,
    },
    Absent {
        parent: Arc<NativeDirectory>,
        component: Component,
    },
}

/// One unparsed restriction source, without private-user protection or source authority.
pub(crate) struct ProjectSource(Observation);

impl ProjectSource {
    /// Selects only `.oclank/config.toml` relative to the original held worktree.
    pub(crate) fn open(worktree: &Arc<DirectoryIdentity>) -> Result<Self, ProjectSourceError> {
        worktree.recheck()?;
        let root = &worktree.native;
        let observation = if entry_exists(root, Component::Directory)? {
            let parent = root.open_child(OsStr::new(".oclank"))?;
            if entry_exists(&parent, Component::File)? {
                let file = parent.directory().open_regular(Path::new("config.toml"))?;
                let bytes = read_checked(&parent, &file, read_body)?;
                Observation::Present {
                    parent,
                    file,
                    bytes,
                }
            } else {
                Observation::Absent {
                    parent,
                    component: Component::File,
                }
            }
        } else {
            Observation::Absent {
                parent: Arc::clone(root),
                component: Component::Directory,
            }
        };
        let mut selected = Self(observation);
        selected.recheck()?;
        Ok(selected)
    }

    /// Borrows original untrusted bytes; `None` preserves a checked missing component.
    ///
    /// The complete locked source set and restriction grammar remain caller obligations.
    pub(crate) fn bytes(&self) -> Option<&[u8]> {
        match &self.0 {
            Observation::Present { bytes, .. } => Some(bytes),
            Observation::Absent { .. } => None,
        }
    }

    /// Repeats the original parent/name, object and exact-byte or absence checks.
    pub(crate) fn recheck(&mut self) -> Result<(), ProjectSourceError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(super::native::control::VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        self.recheck_cold()
    }

    #[cfg(not(target_os = "linux"))]
    fn recheck_cold(&self) -> Result<(), ProjectSourceError> {
        match &self.0 {
            Observation::Present {
                parent,
                file,
                bytes,
            } => {
                if read_checked(parent, file, read_body)? != *bytes {
                    return Err(ProjectSourceError::Changed);
                }
                Ok(())
            }
            Observation::Absent { parent, component } => check_absent(parent, || {
                parent
                    .directory()
                    .0
                    .symlink_metadata(component.name())
                    .map(|_| ())
            }),
        }
    }
}

fn entry_exists(
    parent: &NativeDirectory,
    component: Component,
) -> Result<bool, ProjectSourceError> {
    parent.recheck()?;
    let exists = match parent.directory().0.symlink_metadata(component.name()) {
        Ok(metadata)
            if match component {
                Component::Directory => metadata.is_dir(),
                Component::File => metadata.is_file(),
            } =>
        {
            true
        }
        Ok(_) => return Err(ProjectSourceError::WrongKindOrSymlink),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    parent.recheck()?;
    Ok(exists)
}

#[cfg(any(not(target_os = "linux"), test))]
fn check_absent(
    parent: &NativeDirectory,
    lookup: impl FnOnce() -> io::Result<()>,
) -> Result<(), ProjectSourceError> {
    parent.recheck()?;
    match lookup() {
        Ok(()) => return Err(ProjectSourceError::Changed),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    parent.recheck()?;
    Ok(())
}

fn check_file(parent: &NativeDirectory, file: &File) -> Result<(), ProjectSourceError> {
    parent.recheck()?;
    let selected = parent
        .directory()
        .open_regular(Path::new("config.toml"))
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                ProjectSourceError::Changed
            } else {
                error.into()
            }
        })?;
    if !same_file(file, &selected)? {
        return Err(ProjectSourceError::Changed);
    }
    parent.recheck()?;
    Ok(())
}

fn read_checked(
    parent: &NativeDirectory,
    file: &File,
    read: impl FnOnce(&File) -> Result<Vec<u8>, ProjectSourceError>,
) -> Result<Vec<u8>, ProjectSourceError> {
    check_file(parent, file)?;
    let bytes = read(file)?;
    check_file(parent, file)?;
    Ok(bytes)
}

fn read_body(file: &File) -> Result<Vec<u8>, ProjectSourceError> {
    let mut borrowed = file;
    read_bytes(&mut borrowed)
}

fn read_bytes(reader: &mut (impl Read + Seek)) -> Result<Vec<u8>, ProjectSourceError> {
    reader.rewind()?;
    let mut bytes = Vec::new();
    reader
        .take(MAX_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(ProjectSourceError::TooLarge);
    }
    Ok(bytes)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

#[cfg(target_os = "linux")]
mod frame;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) use frame::ProjectVerification;
