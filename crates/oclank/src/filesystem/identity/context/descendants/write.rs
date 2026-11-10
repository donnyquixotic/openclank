//! Writes beneath a directory the context selected: an engine-named
//! temporary file created exclusively, renamed over an existing name or,
//! without replacing anything, into an absent one, and new directories made
//! without following links. Every call is relative to the held directory;
//! no pathname is resolved from the root, nothing is renamed back, and the
//! only name ever removed is the engine's own temporary, by identity.
//! Permission, intent, baseline and chain checks stay the consumer's.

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
pub(crate) use access::{Access, Given};

mod access;

/// The prefix of every temporary file the engine creates in a worktree.
const TEMPORARY_PREFIX: &str = ".oclank-write-";

/// A regular file this process created under a fresh name for new
/// contents, not yet renamed into place.
pub(crate) struct Temporary {
    name: OsString,
    file: File,
    /// What a replacement is to give to whom; `None` for a new file.
    access: Option<Access>,
}

/// Why a rename into an absent name did not happen.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RenameError {
    #[error("an entry already exists at the name")]
    Exists,
    #[error("the filesystem cannot rename without replacing")]
    Unsupported,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A filled temporary: how its access was given, and the permission bits
/// it had then, which verification expects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Filled {
    pub(crate) given: Given,
    /// Set-id and sticky bits included.
    pub(crate) mode: u32,
}

/// A directory kept beyond its selection, held so that it cannot be reused.
pub(crate) struct RetainedDirectory(cap_std::fs::Dir);

impl ContextDirectory<'_> {
    /// Creates an empty temporary file in this directory: readable by its
    /// owner alone when it replaces a file with `access`, so it grants
    /// nothing until [`Temporary::fill`] gives it its final access, and
    /// with the process defaults for a new file, which has no original to
    /// protect.
    ///
    /// # Errors
    ///
    /// Returns the error of a name that could not be drawn or a file that
    /// could not be created.
    pub(crate) fn create_temporary(&self, access: Option<Access>) -> io::Result<Temporary> {
        let mut entropy = [0_u8; 8];
        getrandom::fill(&mut entropy).map_err(io::Error::other)?;
        let suffix = u64::from_le_bytes(entropy);
        let name = OsString::from(format!("{TEMPORARY_PREFIX}{suffix:016x}"));
        let creation = if access.is_some() { 0o600 } else { 0o666 };
        let fd = rustix::fs::openat(
            &self.native().directory().0,
            &name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(creation),
        )?;
        Ok(Temporary {
            name,
            file: File::from(fd),
            access,
        })
    }

    /// Keeps this directory beyond its selection.
    ///
    /// # Errors
    ///
    /// Returns the error of a descriptor that could not be duplicated.
    pub(crate) fn retain(&self) -> io::Result<RetainedDirectory> {
        Ok(RetainedDirectory(self.native().directory().0.try_clone()?))
    }

    /// Whether this is the `retained` directory.
    ///
    /// # Errors
    ///
    /// Returns the error of a metadata query that failed.
    pub(crate) fn is_retained(&self, retained: &RetainedDirectory) -> io::Result<bool> {
        let this = rustix::fs::fstat(&self.native().directory().0)?;
        let kept = rustix::fs::fstat(&retained.0)?;
        Ok(this.st_dev == kept.st_dev && this.st_ino == kept.st_ino)
    }

    /// Removes `temporary`'s name when it still holds the engine's own
    /// object, as the next call after the check; `false` when another
    /// object is there, which is left alone.
    ///
    /// # Errors
    ///
    /// Returns the error of the lookup or the removal.
    pub(crate) fn remove_temporary(&self, temporary: &Temporary) -> io::Result<bool> {
        // Linux offers no removal conditional on the object, so the window
        // between the check and the removal remains (D71 W3b).
        if !self.holds(&temporary.name, &temporary.file)? {
            return Ok(false);
        }
        rustix::fs::unlinkat(
            &self.native().directory().0,
            &temporary.name,
            AtFlags::empty(),
        )?;
        Ok(true)
    }

    /// Renames `temporary` over the entry at `name`; the replaced object's
    /// bytes are never written.
    ///
    /// # Errors
    ///
    /// Returns the error of the rename, which does not prove that nothing
    /// was renamed.
    pub(crate) fn install_replacing(&self, temporary: &Temporary, name: &OsStr) -> io::Result<()> {
        let directory = &self.native().directory().0;
        Ok(rustix::fs::renameat(
            directory,
            &temporary.name,
            directory,
            name,
        )?)
    }

    /// Renames `temporary` into `name`, which must be absent; an entry that
    /// appeared there is left as it is.
    ///
    /// # Errors
    ///
    /// Returns [`RenameError::Exists`] or [`RenameError::Unsupported`]
    /// when nothing was renamed, and [`RenameError::Io`] for an error that
    /// does not prove it.
    pub(crate) fn install_new(
        &self,
        temporary: &Temporary,
        name: &OsStr,
    ) -> Result<(), RenameError> {
        let directory = &self.native().directory().0;
        match rustix::fs::renameat_with(
            directory,
            &temporary.name,
            directory,
            name,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => Ok(()),
            Err(rustix::io::Errno::EXIST) => Err(RenameError::Exists),
            Err(rustix::io::Errno::INVAL | rustix::io::Errno::NOSYS) => {
                Err(RenameError::Unsupported)
            }
            Err(error) => Err(RenameError::Io(error.into())),
        }
    }

    /// Whether `name` here, not followed, is absent.
    ///
    /// # Errors
    ///
    /// Returns the error of a lookup that could not tell.
    pub(crate) fn lacks(&self, name: &OsStr) -> io::Result<bool> {
        match rustix::fs::statat(
            &self.native().directory().0,
            name,
            AtFlags::SYMLINK_NOFOLLOW,
        ) {
            Ok(_) => Ok(false),
            Err(rustix::io::Errno::NOENT) => Ok(true),
            Err(error) => Err(error.into()),
        }
    }

    /// Whether `name` here is the object `temporary` created.
    ///
    /// # Errors
    ///
    /// Returns the error of a lookup that could not tell.
    pub(crate) fn holds_temporary(&self, name: &OsStr, temporary: &Temporary) -> io::Result<bool> {
        self.holds(name, &temporary.file)
    }

    /// Whether `temporary`'s own name still holds its object.
    ///
    /// # Errors
    ///
    /// Returns the error of a lookup that could not tell.
    pub(crate) fn keeps_temporary(&self, temporary: &Temporary) -> io::Result<bool> {
        self.holds(&temporary.name, &temporary.file)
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

    /// Writes `bytes`, gives a replacement its final access in one call,
    /// and syncs the file, which must still have the one link it was
    /// created with.
    ///
    /// # Errors
    ///
    /// Returns the error of a write, an access step or a sync, or of a file
    /// that gained a link.
    pub(crate) fn fill(&self, bytes: &[u8]) -> io::Result<Filled> {
        let mut file = &self.file;
        file.write_all(bytes)?;
        let given = match &self.access {
            Some(access) => access.give(&self.file)?,
            None => Given::Default,
        };
        file.sync_all()?;
        let filled = rustix::fs::fstat(&self.file)?;
        if filled.st_nlink != 1 {
            return Err(io::Error::other(format!(
                "the temporary file has {} links",
                filled.st_nlink
            )));
        }
        Ok(Filled {
            given,
            mode: filled.st_mode & 0o7777,
        })
    }
}

impl super::regular::SelectedRegular<'_, '_> {
    /// Whether this selection is the object `temporary` created.
    ///
    /// # Errors
    ///
    /// Returns the error of a metadata query that failed.
    pub(crate) fn is_temporary(&self, temporary: &Temporary) -> io::Result<bool> {
        let selected = rustix::fs::fstat(self.metadata())?;
        let created = rustix::fs::fstat(&temporary.file)?;
        Ok(selected.st_dev == created.st_dev && selected.st_ino == created.st_ino)
    }
}

impl RetainedRegular {
    /// Whether the object is as a replacement leaves it: one link fewer
    /// than observed, with the same size and modification time.
    ///
    /// # Errors
    ///
    /// Returns the error of a metadata query that failed.
    pub(crate) fn retired(&self) -> io::Result<bool> {
        let now = rustix::fs::fstat(self.metadata())?;
        Ok(self.stamp().retired_as(&now))
    }
}

#[cfg(test)]
mod tests;
