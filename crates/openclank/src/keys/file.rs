//! The private key files: one per endpoint in the configuration's `keys`
//! directory, a regular file readable by its owner alone where the platform
//! says so with a mode, written whole through a rename.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

use crate::filesystem;

/// The largest key file read, in bytes: a key and a line ending.
const MAX_FILE_BYTES: u64 = 8 * 1024;

/// Why a key file cannot be read or written. No variant carries its contents.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FileError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("it is not a regular file")]
    NotRegular,
    #[error("the keys directory that holds it is a link or not a directory")]
    DirNotDir,
    /// Only Unix says who may read a file with a mode.
    #[cfg(unix)]
    #[error("others can read or change it (mode {0:o}); make it yours alone with chmod 600")]
    Shared(u32),
    /// Only Unix says who may enter a directory with a mode.
    #[cfg(unix)]
    #[error("others can enter the keys directory (mode {0:o}); make it yours alone with chmod 700")]
    SharedDir(u32),
    #[error("it is larger than {MAX_FILE_BYTES} bytes")]
    TooLarge,
}

/// The bytes of the key file at `path`, or `None` when there is none.
pub(super) fn read(path: &Path) -> Result<Option<Vec<u8>>, FileError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() {
        return Err(FileError::NotRegular);
    }
    private(&metadata)?;
    if metadata.len() > MAX_FILE_BYTES {
        return Err(FileError::TooLarge);
    }
    Ok(Some(fs::read(path)?))
}

/// Writes `bytes` as the key file at `path`, readable by its owner alone,
/// replacing any file there whole, in a directory only its owner can enter.
pub(super) fn write(path: &Path, bytes: &[u8]) -> Result<(), FileError> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("the key file has no directory"))?;
    create_private_dir(dir)?;
    private_dir(&fs::symlink_metadata(dir)?)?;
    // An endpoint identifier has no `.`, so a staged file shadows no key.
    filesystem::replace_whole(path, bytes, create_private)?;
    Ok(())
}

/// Removes the key file at `path`, if there is one.
pub(super) fn remove(path: &Path) -> Result<(), FileError> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Refuses a keys directory others can enter, list or change, which an
/// existing one may be.
#[cfg(unix)]
fn private_dir(metadata: &Metadata) -> Result<(), FileError> {
    use std::os::unix::fs::PermissionsExt;
    if !metadata.is_dir() {
        return Err(FileError::DirNotDir);
    }
    let mode = metadata.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(FileError::SharedDir(mode));
    }
    Ok(())
}

/// Windows keeps access in an ACL, which the directory inherits from the
/// user's own configuration directory.
#[cfg(windows)]
fn private_dir(metadata: &Metadata) -> Result<(), FileError> {
    if metadata.is_dir() {
        Ok(())
    } else {
        Err(FileError::DirNotDir)
    }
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
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(windows)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn create_private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(windows)]
fn create_private(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}
