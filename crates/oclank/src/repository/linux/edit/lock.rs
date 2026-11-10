//! The worktree lock: one file per worktree in the data directory, locked
//! exclusively while an edit is checked and installed, so two sessions on
//! one worktree never interleave a check and a write. The operating system
//! releases it when the holder exits.

use std::fs::{self, OpenOptions, TryLockError};
use std::path::Path;
use std::thread;
use std::time::Duration;

use oclank_core::record::ContentHash;
use oclank_core::tools::{LockFailure, Stop, Stopped, WorktreeLock};

/// How often a waiting edit tries a lock another session holds.
const RETRY_EVERY: Duration = Duration::from_millis(20);

/// Takes the lock of `worktree` in `locks`, waiting until `stop` says to
/// stop.
///
/// # Errors
///
/// Returns [`LockFailure`] when the lock was not taken.
pub(super) fn worktree(
    locks: &Path,
    worktree: &str,
    stop: &Stop,
) -> Result<WorktreeLock, LockFailure> {
    fs::create_dir_all(locks)?;
    let name = format!(
        "worktree-{}.lock",
        ContentHash::of(worktree.as_bytes()).as_str()
    );
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(locks.join(name))?;
    loop {
        match file.try_lock() {
            // Closing the file releases the lock.
            Ok(()) => return Ok(WorktreeLock::new(Box::new(file))),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        match stop.check() {
            Ok(()) => thread::sleep(RETRY_EVERY),
            Err(Stopped::Cancelled) => return Err(LockFailure::Cancelled),
            Err(Stopped::TimedOut) => return Err(LockFailure::Busy),
        }
    }
}
