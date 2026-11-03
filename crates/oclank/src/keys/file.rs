//! The private key files: one per endpoint in the configuration's `keys`
//! directory, a regular file readable by its owner alone where the platform
//! says so with a mode, read through checks on the opened handle.

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::Path;

/// The largest key file read, in bytes: a key and a line ending.
const MAX_FILE_BYTES: u64 = 8 * 1024;

/// Why a key file cannot be read or written. No variant carries its
/// contents.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FileError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("it is {0}, not a regular file")]
    NotRegular(&'static str),
    #[error("others can read or change it (mode {0:o}); make it yours alone with chmod 600")]
    Shared(u32),
    #[error("it is larger than {MAX_FILE_BYTES} bytes")]
    TooLarge,
    #[error("it was replaced while it was being opened")]
    Replaced,
}

/// The bytes of the key file at `path`, or `None` when there is none.
pub(super) fn read(path: &Path) -> Result<Option<Vec<u8>>, FileError> {
    let named = match fs::symlink_metadata(path) {
        Ok(named) => named,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // Checked before opening, so that a link is not followed and a FIFO
    // does not block the open.
    check(&named)?;
    let file = File::open(path)?;
    let opened = file.metadata()?;
    check(&opened)?;
    if !same_file(&named, &opened) {
        return Err(FileError::Replaced);
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if !u64::try_from(bytes.len()).is_ok_and(|len| len <= MAX_FILE_BYTES) {
        return Err(FileError::TooLarge);
    }
    Ok(Some(bytes))
}

fn check(metadata: &Metadata) -> Result<(), FileError> {
    let kind = metadata.file_type();
    if kind.is_symlink() {
        return Err(FileError::NotRegular("a symbolic link"));
    }
    if kind.is_dir() {
        return Err(FileError::NotRegular("a directory"));
    }
    if !kind.is_file() {
        return Err(FileError::NotRegular("a special file"));
    }
    private(metadata)?;
    if metadata.len() > MAX_FILE_BYTES {
        return Err(FileError::TooLarge);
    }
    Ok(())
}

#[cfg(unix)]
fn private(metadata: &Metadata) -> Result<(), FileError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = metadata.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(FileError::Shared(mode));
    }
    Ok(())
}

/// Windows keeps access in an ACL, not a mode, and the file inherits the
/// configuration directory's, which is the user's own.
#[cfg(windows)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the Unix check fails, and both share one signature"
)]
const fn private(_metadata: &Metadata) -> Result<(), FileError> {
    Ok(())
}

#[cfg(unix)]
fn same_file(named: &Metadata, opened: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    named.dev() == opened.dev() && named.ino() == opened.ino()
}

/// The checks before and after the open stand for this on Windows, whose
/// file identity is not in the stable library.
#[cfg(windows)]
const fn same_file(_named: &Metadata, _opened: &Metadata) -> bool {
    true
}
