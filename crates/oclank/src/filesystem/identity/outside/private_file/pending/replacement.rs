//! Atomic replacement retains the new named file and the original detached target separately.

use std::ffi::OsString;
use std::fs::File;
use std::sync::Arc;

use super::{
    Directory, OsStr, PendingFile, PrivateDirectory, PrivateError, PrivateFile, PrivateFileError,
    io,
};
use crate::filesystem::identity::same_file;

/// The original replaced object, with no remaining named-file claim.
pub(crate) struct RetiredFile {
    file: File,
    parent: Arc<PrivateDirectory>,
}

impl RetiredFile {
    /// Borrows the original descriptor; callers guard exact original-byte reads independently.
    pub(crate) const fn file(&self) -> &File {
        &self.file
    }

    /// Borrows the exact retained parent without selecting or checking a replacement.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) const fn parent(&self) -> &Arc<PrivateDirectory> {
        &self.parent
    }

    /// Checks the detached object's original private profile inside the complete owner's frame.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) fn recheck_within(
        &self,
        checked: &crate::filesystem::identity::outside::private::CheckedPrivateDirectory<'_, '_>,
    ) -> Result<(), PrivateFileError> {
        checked.require(&self.parent)?;
        self.parent
            .principal()
            .check_retired_file_controlled(&self.file, checked.controls())
            .map_err(PrivateError::from)?;
        Ok(())
    }

    /// Repeats private parent, captured-owner, access, kind, filesystem and zero-link checks.
    pub(crate) fn recheck(&self) -> Result<(), PrivateFileError> {
        self.parent.recheck()?;
        self.require_profile()?;
        self.parent.recheck()?;
        Ok(())
    }

    /// Checks the original detached-file profile without selecting or checking a parent.
    pub(in crate::filesystem::identity::outside) fn require_profile(
        &self,
    ) -> Result<(), PrivateFileError> {
        self.parent
            .principal()
            .check_retired_file(&self.file)
            .map_err(PrivateError::from)?;
        Ok(())
    }
}

/// Both original descriptors after a checked native replacement, without byte or durability proof.
pub(crate) struct ReplacedFile {
    installed: PrivateFile,
    retired: RetiredFile,
    pending_name: OsString,
}

impl ReplacedFile {
    /// Requires the new named single-link object and the original detached zero-link object.
    pub(crate) fn recheck(&self) -> Result<(), PrivateFileError> {
        self.installed.recheck()?;
        self.retired.recheck()?;
        require_absent(&self.installed.parent, &self.pending_name)?;
        self.installed.recheck()
    }

    /// Transfers both checked originals for independent byte validation and transaction completion.
    pub(crate) fn into_parts(self) -> Result<(PrivateFile, RetiredFile), PrivateFileError> {
        self.recheck()?;
        Ok((self.installed, self.retired))
    }
}

impl PendingFile {
    /// Replaces the original target atomically within the same original private namespace.
    ///
    /// The caller holds the original binding/exclusive rules locks and separately validates
    /// source bytes, the permitted target, pending file sync and complete transaction durability.
    /// Failure performs no cleanup or rollback; no-replace installation remains separate.
    pub(crate) fn install_replacing(
        self,
        original: PrivateFile,
    ) -> Result<ReplacedFile, PrivateFileError> {
        #[cfg(target_os = "linux")]
        {
            self.replace_guarded(original, |_| Ok(()))
        }
        #[cfg(not(target_os = "linux"))]
        self.replace_with(original, rename_existing)
    }

    #[cfg(any(not(target_os = "linux"), test))]
    fn replace_with(
        self,
        original: PrivateFile,
        rename: impl FnOnce(&Directory, &OsStr, &OsStr) -> io::Result<()>,
    ) -> Result<ReplacedFile, PrivateFileError> {
        #[cfg(target_os = "linux")]
        {
            self.replace_guarded_with(original, rename, |_| Ok(()))
        }
        #[cfg(not(target_os = "linux"))]
        self.replace_local_with(original, rename)
    }

    #[cfg(not(target_os = "linux"))]
    fn replace_local_with(
        self,
        original: PrivateFile,
        rename: impl FnOnce(&Directory, &OsStr, &OsStr) -> io::Result<()>,
    ) -> Result<ReplacedFile, PrivateFileError> {
        self.0.recheck()?;
        original.require_location(&self.0.parent, &original.name)?;
        if same_file(self.0.file(), original.file())? {
            return Err(PrivateFileError::Changed);
        }
        self.0.recheck()?;
        rename(
            self.0.parent.outside().native.directory(),
            &self.0.name,
            &original.name,
        )?;
        let PrivateFile { file, parent, name } = original;
        let mut installed = self.0;
        let pending_name = std::mem::replace(&mut installed.name, name);
        let selected = ReplacedFile {
            installed,
            retired: RetiredFile { file, parent },
            pending_name,
        };
        selected.recheck()?;
        Ok(selected)
    }
    /// Retains native conversion and original local checks around transient descriptor callbacks.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity::outside) fn replace_guarded<E: From<PrivateFileError>>(
        self,
        original: PrivateFile,
        guard: impl FnMut(super::transition::InstallationFiles<'_>) -> Result<(), E>,
    ) -> Result<ReplacedFile, E> {
        self.replace_guarded_with(original, rename_existing, guard)
    }

    #[cfg(target_os = "linux")]
    fn replace_guarded_with<E: From<PrivateFileError>>(
        self,
        original: PrivateFile,
        rename: impl FnOnce(&Directory, &OsStr, &OsStr) -> io::Result<()>,
        mut guard: impl FnMut(super::transition::InstallationFiles<'_>) -> Result<(), E>,
    ) -> Result<ReplacedFile, E> {
        self.0.recheck()?;
        original.require_location(&self.0.parent, &original.name)?;
        if same_file(self.0.file(), original.file()).map_err(PrivateFileError::from)? {
            return Err(PrivateFileError::Changed.into());
        }
        self.0.recheck()?;
        let selected = self.replace_transition(original, rename, &mut guard)?;
        selected.recheck()?;
        Ok(selected)
    }
    #[cfg(target_os = "linux")]
    fn replace_transition<E: From<PrivateFileError>>(
        self,
        original: PrivateFile,
        rename: impl FnOnce(&Directory, &OsStr, &OsStr) -> io::Result<()>,
        guard: &mut impl FnMut(super::transition::InstallationFiles<'_>) -> Result<(), E>,
    ) -> Result<ReplacedFile, E> {
        guard(super::transition::InstallationFiles::Before {
            pending: &self.0,
            original: Some(&original),
        })?;
        rename(
            self.0.parent.outside().native.directory(),
            &self.0.name,
            &original.name,
        )
        .map_err(PrivateFileError::from)?;
        let PrivateFile { file, parent, name } = original;
        let mut installed = self.0;
        let pending_name = std::mem::replace(&mut installed.name, name);
        let selected = ReplacedFile {
            installed,
            retired: RetiredFile { file, parent },
            pending_name,
        };
        guard(super::transition::InstallationFiles::After {
            installed: &selected.installed,
            retired: Some(&selected.retired),
        })?;
        Ok(selected)
    }
}

fn require_absent(parent: &PrivateDirectory, name: &OsStr) -> Result<(), PrivateFileError> {
    require_absent_with(parent, || {
        parent
            .outside()
            .native
            .directory()
            .0
            .symlink_metadata(name)
            .map(|_| ())
    })
}

fn require_absent_with(
    parent: &PrivateDirectory,
    lookup: impl FnOnce() -> io::Result<()>,
) -> Result<(), PrivateFileError> {
    parent.recheck()?;
    require_absent_query(lookup)?;
    parent.recheck()?;
    Ok(())
}

fn require_absent_query(lookup: impl FnOnce() -> io::Result<()>) -> Result<(), PrivateFileError> {
    match lookup() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(()) => Err(PrivateFileError::Changed),
    }
}

#[cfg(target_os = "linux")]
fn rename_existing(directory: &Directory, old: &OsStr, new: &OsStr) -> io::Result<()> {
    rustix::fs::renameat(&directory.0, old, &directory.0, new).map_err(io::Error::from)
}

#[cfg(not(target_os = "linux"))]
fn rename_existing(_directory: &Directory, _old: &OsStr, _new: &OsStr) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic private replacement is unsupported",
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(all(test, not(target_os = "linux")))]
mod unsupported;

#[cfg(target_os = "linux")]
mod source;
