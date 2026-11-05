//! Named private regular-file objects are retained without reading their contents.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

use super::private::{PrivateDirectory, PrivateError};
use super::require_outside;
use crate::filesystem::Directory;
use crate::filesystem::identity::{IdentityError, native::require_child_name, same_file};

/// Why a private file cannot supply its original named-object proof.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PrivateFileError {
    #[error(transparent)]
    Private(#[from] PrivateError),
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("private file slot is a symlink or not a regular file")]
    WrongKindOrSymlink,
    #[error("private file selection changed")]
    Changed,
}

/// A retained private file and exact no-follow name; this is not a content snapshot.
pub(crate) struct PrivateFile {
    file: File,
    parent: Arc<PrivateDirectory>,
    name: OsString,
}

impl PrivateFile {
    /// Opens an existing private regular file read-only without inspecting its body.
    pub(crate) fn open(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
    ) -> Result<Self, PrivateFileError> {
        Self::select(parent, name, open_regular)
    }

    /// Borrows the retained descriptor; callers recheck around content I/O.
    pub(crate) const fn file(&self) -> &File {
        &self.file
    }

    /// Borrows the retained namespace chain for checked directory durability.
    pub(crate) const fn parent(&self) -> &Arc<PrivateDirectory> {
        &self.parent
    }

    /// Rechecks the original name, file object, private properties and namespace chain.
    pub(crate) fn recheck(&self) -> Result<(), PrivateFileError> {
        self.recheck_with(open_regular)
    }

    fn recheck_with(
        &self,
        open: impl FnOnce(&Directory, &OsStr) -> Result<File, PrivateFileError>,
    ) -> Result<(), PrivateFileError> {
        self.parent.recheck()?;
        let selected = checked_open(
            &self.parent,
            open(self.parent.outside().native.directory(), &self.name),
        )
        .map_err(|error| match error {
            PrivateFileError::Io(error) if error.kind() == io::ErrorKind::NotFound => {
                PrivateFileError::Changed
            }
            error => error,
        })?;
        if !same_file(&self.file, &selected)? {
            return Err(PrivateFileError::Changed);
        }
        self.parent.check_file(&self.file)?;
        self.parent.recheck()?;
        Ok(())
    }

    fn select(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
        open: impl FnOnce(&Directory, &OsStr) -> Result<File, PrivateFileError>,
    ) -> Result<Self, PrivateFileError> {
        require_child_name(name)?;
        parent.recheck()?;
        let outside = parent.outside();
        require_outside(
            &outside.canonical_path().join(name),
            &outside.repository,
            &outside.worktree,
        )
        .map_err(PrivateError::from)?;
        let file = checked_open(parent, open(outside.native.directory(), name))?;
        let selected = Self {
            file,
            parent: Arc::clone(parent),
            name: name.to_owned(),
        };
        selected.recheck()?;
        Ok(selected)
    }
}

fn checked_open(
    parent: &PrivateDirectory,
    opened: Result<File, PrivateFileError>,
) -> Result<File, PrivateFileError> {
    match opened {
        Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            parent.recheck()?;
            Err(PrivateFileError::Io(error))
        }
        result => result,
    }
}

fn open_regular(directory: &Directory, name: &OsStr) -> Result<File, PrivateFileError> {
    if !directory.0.symlink_metadata(name)?.is_file() {
        return Err(PrivateFileError::WrongKindOrSymlink);
    }
    Ok(directory.open_regular(Path::new(name))?)
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, target_os = "macos"))]
mod unsupported;
