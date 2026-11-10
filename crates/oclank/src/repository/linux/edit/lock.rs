//! The worktree lock: one file per worktree beneath the session's data
//! root, locked exclusively while an edit is checked and installed, so two
//! sessions on one worktree never interleave a check and a write. Every
//! step is relative to the data root the session holds and follows no
//! link: the `locks` directory and the lock file must be this user's own,
//! and the name must still hold the locked file once it is locked. The
//! operating system releases the lock when the holder exits.

use std::fs::{File, TryLockError};
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::thread;
use std::time::Duration;

use oclank_core::record::ContentHash;
use oclank_core::tools::{LockFailure, Stop, Stopped, WorktreeLock};
use rustix::fs::{AtFlags, Mode, OFlags};

use crate::filesystem::identity::native::NativeDirectory;

/// The directory beneath the data root that holds the locks.
const LOCKS: &str = "locks";

/// How often a waiting edit tries a lock another session holds.
const RETRY_EVERY: Duration = Duration::from_millis(20);

/// Takes the lock of `worktree` beneath the data root `data`, waiting
/// until `stop` says to stop.
///
/// # Errors
///
/// Returns [`LockFailure`] when the lock was not taken, including when
/// the lock's directory or file is not this user's own or is a link.
pub(super) fn worktree(
    data: &NativeDirectory,
    worktree: &str,
    stop: &Stop,
) -> Result<WorktreeLock, LockFailure> {
    give_up_if_stopped(stop)?;
    let locks = data.private_child(LOCKS)?;
    let name = format!(
        "worktree-{}.lock",
        ContentHash::of(worktree.as_bytes()).as_str()
    );
    loop {
        let file = own_file(&locks, &name)?;
        match file.try_lock() {
            // A name that no longer holds the locked file was replaced
            // meanwhile, so the lock is taken again on what it holds now.
            Ok(()) if names(&locks, &name, &file)? => {
                // A stop that came while the lock was taken releases it.
                give_up_if_stopped(stop)?;
                return Ok(WorktreeLock::new(Box::new(file)));
            }
            Ok(()) | Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        match stop.check() {
            Ok(()) => thread::sleep(RETRY_EVERY),
            Err(Stopped::Cancelled) => return Err(LockFailure::Cancelled),
            Err(Stopped::TimedOut) => return Err(LockFailure::Busy),
        }
    }
}

/// The failure a stop that has come means for the wait.
fn give_up_if_stopped(stop: &Stop) -> Result<(), LockFailure> {
    match stop.check() {
        Ok(()) => Ok(()),
        Err(Stopped::Cancelled) => Err(LockFailure::Cancelled),
        Err(Stopped::TimedOut) => Err(LockFailure::Busy),
    }
}

/// The lock file `name` in `locks`, made private when absent.
fn own_file(locks: &OwnedFd, name: &str) -> io::Result<File> {
    let fd = rustix::fs::openat(
        locks,
        name,
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    let kind = rustix::fs::fstat(&fd)?;
    if rustix::fs::FileType::from_raw_mode(kind.st_mode) != rustix::fs::FileType::RegularFile {
        return Err(io::Error::other("the worktree lock is not a regular file"));
    }
    require_own(&fd)?;
    Ok(File::from(fd))
}

/// Refuses an object another user owns or others may write.
fn require_own(fd: &impl AsFd) -> io::Result<()> {
    let found = rustix::fs::fstat(fd)?;
    if found.st_uid != rustix::process::geteuid().as_raw() || found.st_mode & 0o022 != 0 {
        return Err(io::Error::other(
            "the worktree lock's directory or file is not private to this user",
        ));
    }
    Ok(())
}

/// Whether `name` in `locks`, not followed, still holds `file`.
fn names(locks: &OwnedFd, name: &str, file: &File) -> io::Result<bool> {
    let held = rustix::fs::fstat(file)?;
    match rustix::fs::statat(locks, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(entry) => Ok(entry.st_dev == held.st_dev && entry.st_ino == held.st_ino),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
