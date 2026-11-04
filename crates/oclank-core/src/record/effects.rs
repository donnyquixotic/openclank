//! The operating-system calls the session store makes.
//!
//! Everything durable goes through this boundary, so a test can stop the
//! store at any write, sync or rename and look at what a crash at that moment
//! would leave. The real implementation lives in the binary, which owns the
//! platform differences. Every fallible method returns the operating system's
//! error, `NotFound` for a missing file.

use std::any::Any;
use std::ffi::OsString;
use std::io;
use std::path::Path;

/// Exclusive ownership of a lock file, released when dropped.
pub type LockGuard = Box<dyn Any + Send>;

/// The result of trying to take a lock.
pub enum LockAttempt {
    /// The lock is held until the guard is dropped.
    Held(LockGuard),
    /// Another owner holds it.
    Busy {
        /// The lock file's informational contents.
        owner: String,
    },
}

/// An open file the store appends to.
#[expect(
    clippy::missing_errors_doc,
    reason = "the module doc states every error"
)]
pub trait StoreFile: Send {
    /// Appends all of `bytes`; after a failure some of them may remain.
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()>;

    /// The file's current length.
    fn size(&mut self) -> io::Result<u64>;

    /// Cuts the file to `len` bytes.
    fn truncate(&mut self, len: u64) -> io::Result<()>;

    /// Makes everything written so far durable; after a failure, nothing
    /// since the last success can be assumed durable.
    fn sync_data(&mut self) -> io::Result<()>;
}

/// The operating-system calls behind the session store.
///
/// A name becomes durable only when its directory is synced, and a file's
/// bytes only when the file is, which is what the store's ordering relies on.
#[expect(
    clippy::missing_errors_doc,
    reason = "the module doc states every error"
)]
pub trait Effects: Send + Sync {
    /// The current time, RFC 3339 UTC with milliseconds.
    fn now(&self) -> String;

    /// Reads a whole file.
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;

    /// Opens a regular file without following a final symbolic link or
    /// waiting for a FIFO. Reads stay on the opened file if its name changes.
    /// Content limits belong to the caller.
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn io::Read + Send>>;

    /// Lists the names in a directory.
    fn list(&self, dir: &Path) -> io::Result<Vec<OsString>>;

    /// Creates one directory: `AlreadyExists` when it is there, and
    /// `NotFound` when its parent is not.
    fn create_dir(&self, dir: &Path) -> io::Result<()>;

    /// Creates a file, or empties an existing one, and opens it for append.
    fn create(&self, path: &Path) -> io::Result<Box<dyn StoreFile>>;

    /// Opens an existing file for append.
    fn open_append(&self, path: &Path) -> io::Result<Box<dyn StoreFile>>;

    /// Renames a file, replacing any file at `to`.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    /// Removes a file.
    fn remove(&self, path: &Path) -> io::Result<()>;

    /// Makes a directory's entries durable.
    fn sync_dir(&self, dir: &Path) -> io::Result<()>;

    /// Tries to take the exclusive advisory lock on `path`, recording `owner`
    /// in the file on success. The lock dies with the process, and a held
    /// lock is not an error.
    fn try_lock(&self, path: &Path, owner: &str) -> io::Result<LockAttempt>;
}
