//! The file-system steps every durable write is made of: a file written
//! whole and synced, a name created or published with its directory synced,
//! and the session lock. Each step's order is the durability rule, so the
//! writer, the reader and the repair protocol all take them from here.

use std::io;
use std::path::Path;

use super::writer::WriteError;
use super::{ContentHash, Effects, Layout, LockAttempt, LockGuard, PayloadKey, PayloadRef, Record};

/// The bytes of `record` as one line of a segment.
pub(super) fn encode_line(record: &Record) -> Result<String, serde_json::Error> {
    let mut line = serde_json::to_string(record)?;
    line.push('\n');
    Ok(line)
}

pub(super) fn take_lock(
    effects: &dyn Effects,
    layout: &Layout,
    at: &str,
) -> Result<LockGuard, WriteError> {
    let owner = format!("pid {} since {at}", std::process::id());
    match effects.try_lock(&layout.lock(), &owner) {
        Ok(LockAttempt::Held(guard)) => Ok(guard),
        Ok(LockAttempt::Busy { owner }) => Err(WriteError::InUse { owner }),
        Err(error) => Err(WriteError::Create(error)),
    }
}

/// The directory holding `path`. A relative path's last parent is empty,
/// which no system call accepts, and the walk upward ends at the working
/// directory.
pub(super) fn containing_dir(path: &Path) -> Option<&Path> {
    let working_dir = Path::new(".");
    match path.parent() {
        _ if path == working_dir => None,
        Some(parent) if parent.as_os_str().is_empty() => Some(working_dir),
        parent => parent,
    }
}

/// Directory creation and sync operations shared by durable record and policy writers.
pub trait DirectoryEffects {
    /// Creates one directory, returning `AlreadyExists` for an existing name.
    ///
    /// # Errors
    ///
    /// Returns the operating system's directory-creation failure.
    fn create_directory(&self, dir: &Path) -> io::Result<()>;

    /// Makes the directory's current entries durable.
    ///
    /// # Errors
    ///
    /// Returns the operating system's directory-sync failure.
    fn sync_directory(&self, dir: &Path) -> io::Result<()>;
}

impl<T: Effects + ?Sized> DirectoryEffects for T {
    fn create_directory(&self, dir: &Path) -> io::Result<()> {
        Effects::create_dir(self, dir)
    }
    fn sync_directory(&self, dir: &Path) -> io::Result<()> {
        Effects::sync_dir(self, dir)
    }
}

fn try_create_dir(effects: &(impl DirectoryEffects + ?Sized), dir: &Path) -> io::Result<bool> {
    match effects.create_directory(dir) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

/// Creates `dir` and any missing parents, each with its name synced into its
/// parent, since a synced record is worth nothing if a crash can lose its
/// directory. An existing name is synced too, because existing proves nothing:
/// an earlier attempt may have failed that very sync. Only denied permission
/// excuses that, on the ground that a parent we may not read is not one we
/// made.
///
/// # Errors
///
/// Returns a creation or parent-sync failure, except permission denied syncing
/// the parent of an already existing name. A failed attempt may leave visible
/// directories; retrying establishes their durability before success.
pub fn create_dir_durably(
    effects: &(impl DirectoryEffects + ?Sized),
    dir: &Path,
) -> io::Result<()> {
    let Some(parent) = containing_dir(dir) else {
        return Ok(());
    };
    create_dir_durably(effects, parent)?;
    let created = try_create_dir(effects, dir)?;
    match effects.sync_directory(parent) {
        Err(error) if !created && error.kind() == io::ErrorKind::PermissionDenied => Ok(()),
        synced => synced,
    }
}

/// Writes a complete segment header under a temporary name and renames it
/// into place, so that a segment name always means a whole header.
pub(super) fn publish_segment(
    effects: &dyn Effects,
    layout: &Layout,
    segment: u32,
    line: &str,
) -> io::Result<()> {
    let tmp = layout.segment_tmp(segment);
    write_durably(effects, &tmp, line.as_bytes())?;
    effects.rename(&tmp, &layout.segment(segment))?;
    effects.sync_dir(layout.dir())
}

/// A payload is immutable once published: a durable record may already
/// reference it by hash, so an existing file is never replaced.
pub(super) fn publish(
    effects: &dyn Effects,
    layout: &Layout,
    key: PayloadKey,
    bytes: &[u8],
) -> io::Result<PayloadRef> {
    let path = layout.payload(&key);
    match effects.read(&path) {
        Ok(existing) if existing == bytes => {}
        Ok(_) => {
            let message = format!("payload {} already holds other bytes", key.as_str());
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, message));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            write_durably(effects, &path, bytes)?;
            effects.sync_dir(&layout.payloads())?;
        }
        Err(error) => return Err(error),
    }
    Ok(PayloadRef {
        payload: key,
        bytes: bytes.len() as u64,
        hash: ContentHash::of(bytes),
    })
}

/// Writes a new file whole: a length that came up short here would otherwise
/// be published under a name that promises the full content.
pub(super) fn write_durably(effects: &dyn Effects, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = effects.create(path)?;
    file.write_all(bytes)?;
    let size = file.size()?;
    if size != bytes.len() as u64 {
        let message = format!("wrote {size} of {} bytes", bytes.len());
        return Err(io::Error::new(io::ErrorKind::WriteZero, message));
    }
    file.sync_data()
}

/// Removes the file at `path`, if there is one.
pub(super) fn remove_if_present(effects: &dyn Effects, path: &Path) -> io::Result<()> {
    match effects.remove(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
