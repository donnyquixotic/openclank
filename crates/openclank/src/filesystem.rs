//! Files OpenClank keeps for itself: the private data directory, and files
//! replaced whole, such as the configuration and the key file.

#[cfg(windows)]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// Creates a missing data directory privately without changing existing permissions.
pub(crate) fn create_data_directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Replaces the file at `path`, or the file its link names, with `bytes`,
/// whole, as [`openclank_core::staged::replace`] does with `permissions`,
/// then makes the rename durable. An error can come after the rename, from
/// the directory's sync, so a caller that must leave the old file on
/// failure puts it back itself.
pub(crate) fn replace(
    path: &Path,
    bytes: &[u8],
    permissions: Option<fs::Permissions>,
) -> io::Result<()> {
    let path = resolved(path)?;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("the file has no directory"))?;
    openclank_core::staged::replace(&path, bytes, permissions)?;
    sync_dir(dir)
}

/// `path`, or the file its links lead to, made or not: a configuration
/// kept in a dotfiles repository and linked here stays linked when it's
/// written, even before the file it names exists.
///
/// # Errors
///
/// Returns an error for a chain of more than 40 links.
pub(crate) fn resolved(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_owned();
    for _ in 0..40 {
        // An error is a file that isn't a link, or none at all.
        let Ok(target) = fs::read_link(&path) else {
            return Ok(path);
        };
        // An absolute target replaces the directory it's joined to.
        path = match path.parent() {
            Some(dir) => dir.join(target),
            None => target,
        };
    }
    Err(io::Error::other("too many links"))
}

/// Makes `dir`'s entries durable.
pub(crate) fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(test)]
    if faults::sync_fails() {
        return Err(io::Error::other("an injected directory sync failure"));
    }
    sync_dir_entries(dir)
}

#[cfg(unix)]
fn sync_dir_entries(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// A directory opens on Windows only with backup semantics, and its entries
/// are flushed like a file's contents.
#[cfg(windows)]
fn sync_dir_entries(dir: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    // `FILE_FLAG_BACKUP_SEMANTICS` from the Windows API.
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    OpenOptions::new()
        .write(true)
        .custom_flags(BACKUP_SEMANTICS)
        .open(dir)?
        .sync_all()
}

/// A fault point for tests: the directory syncs that are to fail.
#[cfg(test)]
pub(crate) mod faults {
    use std::cell::Cell;

    thread_local! {
        static SYNCS_BEFORE_FAILURE: Cell<Option<u32>> = const { Cell::new(None) };
    }

    /// Lets `succeed` more directory syncs pass on this thread, then fails
    /// the next one, once.
    pub(crate) fn fail_sync_after(succeed: u32) {
        SYNCS_BEFORE_FAILURE.set(Some(succeed));
    }

    /// Whether this sync is the one to fail.
    pub(super) fn sync_fails() -> bool {
        match SYNCS_BEFORE_FAILURE.get() {
            Some(0) => {
                SYNCS_BEFORE_FAILURE.set(None);
                true
            }
            Some(left) => {
                SYNCS_BEFORE_FAILURE.set(Some(left - 1));
                false
            }
            None => false,
        }
    }
}
