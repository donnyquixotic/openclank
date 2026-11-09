//! Named private regular-file objects are retained without reading their contents.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
#[cfg(not(target_os = "linux"))]
use std::path::Path;
use std::sync::Arc;

use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};

use super::private::{PrivateDirectory, PrivateError};
use super::require_outside;
use crate::filesystem::Directory;
#[cfg(any(not(target_os = "linux"), test))]
use crate::filesystem::identity::same_file;
use crate::filesystem::identity::{IdentityError, native::require_child_name};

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

    /// Exclusively creates an empty private regular file without replacing an entry.
    pub(crate) fn create_new(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
    ) -> Result<Self, PrivateFileError> {
        Self::select(parent, name, create_private)
    }

    /// Borrows the retained descriptor; callers recheck around content I/O.
    pub(crate) const fn file(&self) -> &File {
        &self.file
    }

    /// Borrows the original native child name for a deliberate installation transition.
    pub(crate) fn name(&self) -> &OsStr {
        &self.name
    }

    /// Borrows the retained namespace chain for checked directory durability.
    pub(crate) const fn parent(&self) -> &Arc<PrivateDirectory> {
        &self.parent
    }

    /// Requires this exact retained parent proof and native child name without selecting a new file.
    pub(crate) fn require_location(
        &self,
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
    ) -> Result<(), PrivateFileError> {
        self.recheck()?;
        parent.recheck()?;
        self.require_location_fact(parent, name)?;
        self.recheck()
    }

    /// Compares the retained parent and native child name without selecting or checking an object.
    pub(in crate::filesystem::identity::outside) fn require_location_fact(
        &self,
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
    ) -> Result<(), PrivateFileError> {
        if !Arc::ptr_eq(&self.parent, parent) || self.name != name {
            return Err(PrivateFileError::Changed);
        }
        Ok(())
    }

    /// Rechecks the original name, file object, private properties and namespace chain.
    pub(crate) fn recheck(&self) -> Result<(), PrivateFileError> {
        #[cfg(target_os = "linux")]
        {
            self.parent.verify_file(
                self,
                crate::filesystem::identity::native::control::VerificationControl::unbounded(),
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.recheck_with(open_regular)
        }
    }

    #[cfg(any(not(target_os = "linux"), test))]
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

    /// Synchronizes the held object while preserving native failure precedence.
    ///
    /// The caller separately checks original bytes and synchronizes directory ancestors.
    pub(crate) fn sync_all(&self) -> Result<(), PrivateFileError> {
        self.sync_with(File::sync_all)
    }

    fn sync_with(
        &self,
        synchronize: impl FnOnce(&File) -> io::Result<()>,
    ) -> Result<(), PrivateFileError> {
        self.recheck()?;
        synchronize(&self.file)?;
        self.recheck()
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
    #[cfg(target_os = "linux")]
    {
        native::open_regular_controlled(
            directory,
            name,
            crate::filesystem::identity::native::control::VerificationControl::unbounded(),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        if !directory.0.symlink_metadata(name)?.is_file() {
            return Err(PrivateFileError::WrongKindOrSymlink);
        }
        Ok(directory.open_regular(Path::new(name))?)
    }
}

fn create_private(directory: &Directory, name: &OsStr) -> Result<File, PrivateFileError> {
    let mut options = cap_std::fs::OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(all(test, target_os = "linux"))]
    crate::filesystem::identity::directory_open::counter::record_cap_std_name();
    Ok(directory.0.open_with(name, &options)?.into_std())
}

pub(crate) mod pending;

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, target_os = "macos"))]
mod unsupported;

#[cfg(target_os = "linux")]
mod native;

#[cfg(target_os = "linux")]
mod frame;
