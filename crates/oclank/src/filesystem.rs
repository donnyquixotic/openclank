//! Files OpenClank keeps for itself: the private data directory, and files
//! replaced whole, such as the configuration and the key file.

#[cfg(windows)]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io::{self, Write};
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

/// Replaces the file at `path` with `bytes`, whole: they are written to a
/// file beside it that this process alone owns, made by `create`, which
/// must fail if the file exists, then synced and renamed over `path`. An
/// error can come after the rename, from the directory's sync, so a caller
/// that must leave the old file on failure puts it back itself.
pub(crate) fn replace_whole(
    path: &Path,
    bytes: &[u8],
    create: impl Fn(&Path) -> io::Result<File>,
) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("the file has no directory"))?;
    let (staged, mut file) = staged(path, create)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&staged, path));
    if let Err(error) = written {
        // The staged file is this process's alone, and a failure to remove
        // it leaves only an unused file; the write's error is the one to
        // report.
        let _ = fs::remove_file(&staged);
        return Err(error);
    }
    sync_dir(dir)
}

/// A new file beside `path`, named for this process and an attempt, made
/// by `create`; a name another writer holds is passed over, never reused.
fn staged(path: &Path, create: impl Fn(&Path) -> io::Result<File>) -> io::Result<(PathBuf, File)> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("the file has no name"))?
        .to_string_lossy();
    let process = std::process::id();
    for attempt in 0..u16::MAX {
        let candidate = path.with_file_name(format!("{name}.{process}-{attempt}.new"));
        match create(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("no name beside the file is free"))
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
