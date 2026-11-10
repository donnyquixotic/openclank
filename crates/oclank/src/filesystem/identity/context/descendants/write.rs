//! Writes beneath a directory the context selected: an engine-named
//! temporary file created exclusively, installed by an atomic rename within
//! the same held directory, either where nothing is or by exchanging it
//! with the entry there, which stays reachable until it is verified, and
//! new directories made without following links. Every call is relative to
//! the held directory; no pathname is resolved from the root. Permission,
//! intent and baseline checks stay the consumer's.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::time::Instant;

use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
use tokio_util::sync::CancellationToken;

use super::ContextDirectory;
use super::regular::RetainedRegular;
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
    /// The final permission bits, or `None` for a new file's default.
    permissions: Option<u32>,
}

/// Why an atomic rename did not happen.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RenameError {
    #[error("an entry already exists at the name")]
    Exists,
    #[error("the filesystem does not offer this rename")]
    Unsupported,
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl From<rustix::io::Errno> for RenameError {
    fn from(error: rustix::io::Errno) -> Self {
        match error {
            rustix::io::Errno::EXIST => Self::Exists,
            rustix::io::Errno::INVAL | rustix::io::Errno::NOSYS => Self::Unsupported,
            error => Self::Io(error.into()),
        }
    }
}

impl ContextDirectory<'_> {
    /// Creates an empty temporary file in this directory for contents that
    /// will have the permission bits `permissions`, or the process default
    /// for a new file when `None`. A replacement's temporary is readable by
    /// its owner alone until [`Temporary::fill`] gives it its final bits,
    /// so its contents are never more widely readable than the original's.
    ///
    /// # Errors
    ///
    /// Returns the error of a name that could not be drawn or a file that
    /// could not be created.
    pub(crate) fn create_temporary(&self, permissions: Option<u32>) -> io::Result<Temporary> {
        let mut entropy = [0_u8; 8];
        getrandom::fill(&mut entropy).map_err(io::Error::other)?;
        let suffix = u64::from_le_bytes(entropy);
        let name = OsString::from(format!("{TEMPORARY_PREFIX}{suffix:016x}"));
        let creation = if permissions.is_some() { 0o600 } else { 0o666 };
        let fd = rustix::fs::openat(
            &self.native().directory().0,
            &name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(creation),
        )?;
        Ok(Temporary {
            name,
            file: File::from(fd),
            permissions,
        })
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
    /// Returns [`RenameError`] when nothing was installed.
    pub(crate) fn install_new(
        &self,
        temporary: &Temporary,
        name: &OsStr,
    ) -> Result<(), RenameError> {
        self.rename(&temporary.name, name, RenameFlags::NOREPLACE)
    }

    /// Moves the entry at `name` to `temporary`'s name, where nothing is,
    /// undoing an installation that put a foreign object at `name`.
    ///
    /// # Errors
    ///
    /// Returns [`RenameError`] when nothing was moved.
    pub(crate) fn withdraw(&self, temporary: &Temporary, name: &OsStr) -> Result<(), RenameError> {
        self.rename(name, &temporary.name, RenameFlags::NOREPLACE)
    }

    /// Exchanges `temporary` and the entry at `name` in one atomic rename:
    /// `name` then holds the temporary's object and the temporary's name
    /// the displaced one, whose bytes are never written. Exchanging again
    /// undoes it.
    ///
    /// # Errors
    ///
    /// Returns [`RenameError`] when nothing was exchanged.
    pub(crate) fn exchange(&self, temporary: &Temporary, name: &OsStr) -> Result<(), RenameError> {
        self.rename(&temporary.name, name, RenameFlags::EXCHANGE)
    }

    fn rename(&self, from: &OsStr, to: &OsStr, flags: RenameFlags) -> Result<(), RenameError> {
        let directory = &self.native().directory().0;
        Ok(rustix::fs::renameat_with(
            directory, from, directory, to, flags,
        )?)
    }

    /// Whether `name` here is the object `temporary` created.
    ///
    /// # Errors
    ///
    /// Returns the error of a lookup that could not tell.
    pub(crate) fn holds_temporary(&self, name: &OsStr, temporary: &Temporary) -> io::Result<bool> {
        self.holds(name, &temporary.file)
    }

    /// Whether `temporary`'s name here is the `retained` object.
    ///
    /// # Errors
    ///
    /// Returns the error of a lookup that could not tell.
    pub(crate) fn temporary_holds(
        &self,
        temporary: &Temporary,
        retained: &RetainedRegular,
    ) -> io::Result<bool> {
        self.holds(&temporary.name, retained.metadata())
    }

    /// Whether the entry `name`, not followed, is the object `fd` holds.
    fn holds(&self, name: &OsStr, fd: &impl AsFd) -> io::Result<bool> {
        let held = rustix::fs::fstat(fd)?;
        match rustix::fs::statat(
            &self.native().directory().0,
            name,
            AtFlags::SYMLINK_NOFOLLOW,
        ) {
            Ok(entry) => Ok(entry.st_dev == held.st_dev && entry.st_ino == held.st_ino),
            Err(rustix::io::Errno::NOENT) => Ok(false),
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
    /// The engine's name for the temporary file, as results report it.
    pub(crate) fn name(&self) -> &OsStr {
        &self.name
    }

    /// Writes `bytes`, gives the file its final permission bits and syncs
    /// it, checking that it still has the one link it was created with.
    ///
    /// # Errors
    ///
    /// Returns the error of a write, a permission change or a sync, or of a
    /// file that gained a link.
    pub(crate) fn fill(&self, bytes: &[u8]) -> io::Result<()> {
        let mut file = &self.file;
        file.write_all(bytes)?;
        if let Some(permissions) = self.permissions {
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
