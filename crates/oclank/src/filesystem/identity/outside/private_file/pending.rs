//! Exclusive pending files retain one checked object across atomic creation of a final name.

use std::ffi::OsStr;
use std::io;
use std::sync::Arc;

use super::{
    PrivateDirectory, PrivateError, PrivateFile, PrivateFileError, require_child_name,
    require_outside,
};
use crate::filesystem::Directory;

/// An exclusively created private file that can be installed without replacing an entry.
pub(crate) struct PendingFile(PrivateFile);

impl PendingFile {
    /// Exclusively creates the pending name and validates its original native protection.
    pub(crate) fn create_new(
        parent: &Arc<PrivateDirectory>,
        name: &OsStr,
    ) -> Result<Self, PrivateFileError> {
        PrivateFile::create_new(parent, name).map(Self)
    }

    /// Borrows the original checked object for guarded body writes and synchronization.
    pub(crate) const fn checked(&self) -> &PrivateFile {
        &self.0
    }

    /// Moves the same checked object to an absent name in its original private directory.
    ///
    /// The caller separately validates original bytes and file/ancestor durability.
    /// Existing destinations are never replaced; failure performs no file cleanup.
    pub(crate) fn install_new(self, name: &OsStr) -> Result<PrivateFile, PrivateFileError> {
        #[cfg(target_os = "linux")]
        {
            self.install_new_guarded(name, |_| Ok(()))
        }
        #[cfg(not(target_os = "linux"))]
        self.install_with(name, rename_new)
    }

    #[cfg(any(not(target_os = "linux"), test))]
    fn install_with(
        self,
        name: &OsStr,
        rename: impl FnOnce(&Directory, &OsStr, &OsStr) -> io::Result<()>,
    ) -> Result<PrivateFile, PrivateFileError> {
        #[cfg(target_os = "linux")]
        {
            self.install_guarded_with(name, rename, |_| Ok(()))
        }
        #[cfg(not(target_os = "linux"))]
        self.install_local_with(name, rename)
    }

    #[cfg(not(target_os = "linux"))]
    fn install_local_with(
        self,
        name: &OsStr,
        rename: impl FnOnce(&Directory, &OsStr, &OsStr) -> io::Result<()>,
    ) -> Result<PrivateFile, PrivateFileError> {
        require_child_name(name)?;
        self.0.recheck()?;
        let outside = self.0.parent.outside();
        require_outside(
            &outside.canonical_path().join(name),
            &outside.repository,
            &outside.worktree,
        )
        .map_err(PrivateError::from)?;
        rename(outside.native.directory(), &self.0.name, name)?;
        let mut installed = self.0;
        name.clone_into(&mut installed.name);
        installed.recheck()?;
        Ok(installed)
    }
    /// Retains no-replace installation and original local checks around descriptor callbacks.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) fn install_new_guarded<
        E: From<PrivateFileError>,
    >(
        self,
        name: &OsStr,
        guard: impl FnMut(transition::InstallationFiles<'_>) -> Result<(), E>,
    ) -> Result<PrivateFile, E> {
        self.install_guarded_with(name, rename_new, guard)
    }

    #[cfg(target_os = "linux")]
    fn install_guarded_with<E: From<PrivateFileError>>(
        self,
        name: &OsStr,
        rename: impl FnOnce(&Directory, &OsStr, &OsStr) -> io::Result<()>,
        mut guard: impl FnMut(transition::InstallationFiles<'_>) -> Result<(), E>,
    ) -> Result<PrivateFile, E> {
        require_child_name(name).map_err(PrivateFileError::from)?;
        self.0.recheck()?;
        let outside = self.0.parent.outside();
        require_outside(
            &outside.canonical_path().join(name),
            &outside.repository,
            &outside.worktree,
        )
        .map_err(PrivateError::from)
        .map_err(PrivateFileError::from)?;
        let installed = self.install_transition(name, rename, &mut guard)?;
        installed.recheck()?;
        Ok(installed)
    }
    #[cfg(target_os = "linux")]
    fn install_transition<E: From<PrivateFileError>>(
        self,
        name: &OsStr,
        rename: impl FnOnce(&Directory, &OsStr, &OsStr) -> io::Result<()>,
        guard: &mut impl FnMut(transition::InstallationFiles<'_>) -> Result<(), E>,
    ) -> Result<PrivateFile, E> {
        let outside = self.0.parent.outside();
        guard(transition::InstallationFiles::Before {
            pending: &self.0,
            original: None,
        })?;
        rename(outside.native.directory(), &self.0.name, name).map_err(PrivateFileError::from)?;
        let mut installed = self.0;
        name.clone_into(&mut installed.name);
        guard(transition::InstallationFiles::After {
            installed: &installed,
            retired: None,
        })?;
        Ok(installed)
    }
}

#[cfg(target_os = "linux")]
fn rename_new(directory: &Directory, old: &OsStr, new: &OsStr) -> io::Result<()> {
    rustix::fs::renameat_with(
        &directory.0,
        old,
        &directory.0,
        new,
        rustix::fs::RenameFlags::NOREPLACE,
    )
    .map_err(io::Error::from)
}

#[cfg(not(target_os = "linux"))]
fn rename_new(_directory: &Directory, _old: &OsStr, _new: &OsStr) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic private installation is unsupported",
    ))
}

pub(crate) mod replacement;

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, not(target_os = "linux")))]
mod unsupported;

#[cfg(target_os = "linux")]
mod creation;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity::outside) mod transition;

#[cfg(target_os = "linux")]
mod source;
