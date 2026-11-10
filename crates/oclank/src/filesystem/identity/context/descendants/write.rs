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
use super::regular::{RetainedRegular, SelectedRegular, SelectionError};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::sync_directory_controlled;
use crate::filesystem::identity::procfs::Procfs;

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

/// Why a replacement's temporary file cannot take the original's place
/// without granting anyone more access than the original did.
#[derive(Debug, thiserror::Error)]
pub(crate) enum TemporaryError {
    #[error("the file belongs to another user")]
    Owner,
    #[error("the file's group cannot be given to its replacement")]
    Group,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Why writing a file in place did not complete.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Overwrite {
    /// The file could not be reopened unchanged; nothing was written.
    #[error(transparent)]
    Unopened(SelectionError),
    /// Writing began; the file may hold part of the new contents.
    #[error(transparent)]
    Partial(io::Error),
}

/// A directory kept beyond its selection, held so that it cannot be reused.
pub(crate) struct RetainedDirectory(cap_std::fs::Dir);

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
    /// Creates an empty temporary file in this directory: for a new file
    /// with the process defaults, or to replace `original` with its owner,
    /// group and, once [`Temporary::fill`] has run, permission bits, and no
    /// access list the directory would have it inherit. A replacement's
    /// temporary is readable by its owner alone until then, so its contents
    /// are never more widely readable than the original's.
    ///
    /// # Errors
    ///
    /// Returns [`TemporaryError`] when the name could not be drawn, the
    /// file could not be created, or it could not be given the original's
    /// owner and group.
    pub(crate) fn create_temporary(
        &self,
        original: Option<&RetainedRegular>,
    ) -> Result<Temporary, TemporaryError> {
        let mut entropy = [0_u8; 8];
        getrandom::fill(&mut entropy).map_err(io::Error::other)?;
        let suffix = u64::from_le_bytes(entropy);
        let name = OsString::from(format!("{TEMPORARY_PREFIX}{suffix:016x}"));
        let creation = if original.is_some() { 0o600 } else { 0o666 };
        let fd = rustix::fs::openat(
            &self.native().directory().0,
            &name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(creation),
        )
        .map_err(io::Error::from)?;
        let temporary = Temporary {
            name,
            file: File::from(fd),
            permissions: original.map(RetainedRegular::permissions),
        };
        if let Some(original) = original
            && let Err(error) = temporary.take_place_of(original)
        {
            // The engine's own empty file; a failed removal leaves only it.
            self.remove_temporary(&temporary).ok();
            return Err(error);
        }
        Ok(temporary)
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
    /// object; `false` when another object is there, which is left alone.
    ///
    /// # Errors
    ///
    /// Returns the error of the lookup or the removal.
    pub(crate) fn remove_temporary(&self, temporary: &Temporary) -> io::Result<bool> {
        self.remove_holding(&temporary.name, &temporary.file)
    }

    /// Removes `temporary`'s name when it holds `displaced`, the object an
    /// exchange moved there; `false` when another object is there.
    ///
    /// # Errors
    ///
    /// Returns the error of the lookup or the removal.
    pub(crate) fn remove_displaced(
        &self,
        temporary: &Temporary,
        displaced: &RetainedRegular,
    ) -> io::Result<bool> {
        self.remove_holding(&temporary.name, displaced.metadata())
    }

    // Linux offers no removal conditional on the object, so the window
    // between the check and the removal remains; it holds only the
    // engine's random name.
    fn remove_holding(&self, name: &OsStr, object: &impl AsFd) -> io::Result<bool> {
        if !self.holds(name, object)? {
            return Ok(false);
        }
        rustix::fs::unlinkat(&self.native().directory().0, name, AtFlags::empty())?;
        Ok(true)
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

    /// Removes the empty directory `name`, which this engine created.
    ///
    /// # Errors
    ///
    /// Returns the error of the removal; a directory with entries is kept.
    pub(crate) fn remove_directory(&self, name: &OsStr) -> io::Result<()> {
        Ok(rustix::fs::unlinkat(
            &self.native().directory().0,
            name,
            AtFlags::REMOVEDIR,
        )?)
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
    fn take_place_of(&self, original: &RetainedRegular) -> Result<(), TemporaryError> {
        let (owner, group) = original.ownership();
        let created = rustix::fs::fstat(&self.file).map_err(io::Error::from)?;
        if created.st_uid != owner {
            return Err(TemporaryError::Owner);
        }
        if created.st_gid != group {
            rustix::fs::fchown(&self.file, None, Some(rustix::fs::Gid::from_raw(group))).map_err(
                |error| match error {
                    rustix::io::Errno::PERM => TemporaryError::Group,
                    error => TemporaryError::Io(error.into()),
                },
            )?;
        }
        // An access list inherited from the directory would grant entries
        // the original never had once its group bits are restored.
        match rustix::fs::fremovexattr(&self.file, "system.posix_acl_access") {
            Ok(()) | Err(rustix::io::Errno::NODATA | rustix::io::Errno::NOTSUP) => Ok(()),
            Err(error) => Err(TemporaryError::Io(error.into())),
        }
    }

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

impl SelectedRegular<'_, '_> {
    /// Writes `bytes` over the selected file's contents in place and syncs
    /// it, for a file whose access list or ownership a replacement could
    /// not keep: the object, its owner, group, permission bits and access
    /// list stay as they are. The reopen requires the object unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`Overwrite::Unopened`] when nothing was written, and
    /// [`Overwrite::Partial`] when writing began and failed.
    pub(crate) fn overwrite(
        &self,
        kernel: &Procfs,
        bytes: &[u8],
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), Overwrite> {
        let mut file = kernel
            .reopen_regular_writable(self, deadline, cancel)
            .map_err(Overwrite::Unopened)?;
        let length = u64::try_from(bytes.len()).map_err(|_| {
            Overwrite::Partial(io::Error::new(io::ErrorKind::InvalidInput, "too long"))
        })?;
        file.write_all(bytes).map_err(Overwrite::Partial)?;
        file.set_len(length).map_err(Overwrite::Partial)?;
        file.sync_all().map_err(Overwrite::Partial)
    }

    /// Whether the selected file has an access list, which a replacement
    /// does not carry.
    ///
    /// # Errors
    ///
    /// Returns [`SelectionError`] when the file could not be opened or
    /// queried.
    pub(crate) fn has_access_list(
        &self,
        kernel: &Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<bool, SelectionError> {
        self.with_reader(
            kernel,
            deadline,
            cancel,
            |file| match rustix::fs::fgetxattr(
                &*file,
                "system.posix_acl_access",
                &mut [0_u8; 0][..],
            ) {
                Ok(_) | Err(rustix::io::Errno::RANGE) => Ok(true),
                Err(rustix::io::Errno::NODATA | rustix::io::Errno::NOTSUP) => Ok(false),
                Err(error) => Err(SelectionError::Io(error.into())),
            },
        )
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
