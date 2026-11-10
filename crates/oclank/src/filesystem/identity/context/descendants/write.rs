//! Writes beneath a directory the context selected: an engine-named
//! temporary file created exclusively, installed by an atomic rename within
//! the same held directory, and new directories made without following
//! links. Every call is relative to the held directory; no pathname is
//! resolved from the root. Permission, intent and baseline checks stay the
//! consumer's.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::time::Instant;

use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
use tokio_util::sync::CancellationToken;

use super::ContextDirectory;
use super::regular::{RetainedRegular, SelectedRegular, SelectionError, require_same};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::sync_directory_controlled;

/// The prefix of every temporary file the engine creates in a worktree.
const TEMPORARY_PREFIX: &str = ".oclank-write-";

/// A regular file this process created under a fresh name, holding the
/// new contents, synced, and not yet installed.
pub(crate) struct Temporary {
    name: OsString,
    file: File,
}

/// Why an installation without replacement did not happen.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NoReplaceError {
    #[error("an entry already exists at the name")]
    Exists,
    #[error("the filesystem cannot rename without replacing")]
    Unsupported,
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl ContextDirectory<'_> {
    /// Creates a temporary file in this directory holding `bytes`, with the
    /// permission bits `permissions`, or the process default for a new file
    /// when `None`, and syncs it.
    ///
    /// # Errors
    ///
    /// Returns the error of a name that could not be drawn, a file that
    /// could not be created, written or synced, or a file that has more
    /// than the one link it was created with.
    pub(crate) fn create_temporary(
        &self,
        bytes: &[u8],
        permissions: Option<u32>,
    ) -> io::Result<Temporary> {
        let mut entropy = [0_u8; 8];
        getrandom::fill(&mut entropy).map_err(io::Error::other)?;
        let suffix = u64::from_le_bytes(entropy);
        let name = OsString::from(format!("{TEMPORARY_PREFIX}{suffix:016x}"));
        let fd = rustix::fs::openat(
            &self.native().directory().0,
            &name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )?;
        let temporary = Temporary {
            name,
            file: File::from(fd),
        };
        if let Err(error) = temporary.fill(bytes, permissions) {
            // A temporary that is not complete is never installed, so it
            // is removed; a failed removal leaves only the engine's name.
            self.remove_temporary(&temporary).ok();
            return Err(error);
        }
        Ok(temporary)
    }

    /// Removes `temporary`, which was never installed.
    ///
    /// # Errors
    ///
    /// Returns the error of the removal.
    pub(crate) fn remove_temporary(&self, temporary: &Temporary) -> io::Result<()> {
        Ok(rustix::fs::unlinkat(
            &self.native().directory().0,
            &temporary.name,
            AtFlags::empty(),
        )?)
    }

    /// Installs `temporary` as `name`, which must be absent; an entry that
    /// appeared there is left as it is.
    ///
    /// # Errors
    ///
    /// Returns [`NoReplaceError`] when nothing was installed.
    pub(crate) fn install_new(
        &self,
        temporary: &Temporary,
        name: &OsStr,
    ) -> Result<(), NoReplaceError> {
        let directory = &self.native().directory().0;
        match rustix::fs::renameat_with(
            directory,
            &temporary.name,
            directory,
            name,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => Ok(()),
            Err(rustix::io::Errno::EXIST) => Err(NoReplaceError::Exists),
            Err(rustix::io::Errno::INVAL | rustix::io::Errno::NOSYS) => {
                Err(NoReplaceError::Unsupported)
            }
            Err(error) => Err(NoReplaceError::Io(error.into())),
        }
    }

    /// Installs `temporary` as `name` in one atomic rename over the entry
    /// there; the replaced object's bytes are never written.
    ///
    /// # Errors
    ///
    /// Returns the error of the rename, after which nothing was installed.
    pub(crate) fn install_replacing(&self, temporary: &Temporary, name: &OsStr) -> io::Result<()> {
        let directory = &self.native().directory().0;
        Ok(rustix::fs::renameat(
            directory,
            &temporary.name,
            directory,
            name,
        )?)
    }

    /// Whether `temporary`'s name is gone from this directory.
    ///
    /// # Errors
    ///
    /// Returns the error of a lookup that could not tell.
    pub(crate) fn lacks_temporary(&self, temporary: &Temporary) -> io::Result<bool> {
        match rustix::fs::statat(
            &self.native().directory().0,
            &temporary.name,
            AtFlags::SYMLINK_NOFOLLOW,
        ) {
            Ok(_) => Ok(false),
            Err(rustix::io::Errno::NOENT) => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    /// Creates the directory `name` here with the process default
    /// permissions; `false` when a directory or another entry was already
    /// there, which the caller then selects.
    ///
    /// # Errors
    ///
    /// Returns the error of a creation that failed for any other reason.
    pub(crate) fn create_directory(&self, name: &OsStr) -> io::Result<bool> {
        match rustix::fs::mkdirat(
            &self.native().directory().0,
            name,
            Mode::from_raw_mode(0o777),
        ) {
            Ok(()) => Ok(true),
            Err(rustix::io::Errno::EXIST) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Makes this directory's entries durable.
    ///
    /// # Errors
    ///
    /// Returns [`IdentityError`] when the sync failed or the directory is
    /// no longer the one selected.
    pub(crate) fn sync(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), IdentityError> {
        sync_directory_controlled(
            self.native().directory(),
            VerificationControl::bounded(deadline, cancel),
        )
    }
}

impl Temporary {
    fn fill(&self, bytes: &[u8], permissions: Option<u32>) -> io::Result<()> {
        let mut file = &self.file;
        file.write_all(bytes)?;
        if let Some(permissions) = permissions {
            rustix::fs::fchmod(&self.file, Mode::from_raw_mode(permissions))?;
        }
        file.sync_all()?;
        let links = rustix::fs::fstat(&self.file)?.st_nlink;
        if links != 1 {
            return Err(io::Error::other(format!(
                "the temporary file has {links} links"
            )));
        }
        Ok(())
    }
}

impl SelectedRegular<'_, '_> {
    /// Whether this selection is the object `temporary` created.
    ///
    /// # Errors
    ///
    /// Returns [`SelectionError`] when the objects could not be compared.
    pub(crate) fn is_temporary(
        &self,
        temporary: &Temporary,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<bool, SelectionError> {
        let control = VerificationControl::bounded(deadline, cancel);
        match require_same(self.metadata(), &temporary.file.as_fd(), control) {
            Ok(()) => Ok(true),
            Err(SelectionError::Changed) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

impl RetainedRegular {
    /// Whether the object has exactly one link fewer than when it was
    /// selected, as a replaced object does.
    ///
    /// # Errors
    ///
    /// Returns the error of a metadata query that failed.
    pub(crate) fn lost_one_link(&self) -> io::Result<bool> {
        let now = rustix::fs::fstat(self.metadata())?;
        Ok(self.stamp().has_one_link_more_than(&now))
    }
}

#[cfg(test)]
mod tests;
