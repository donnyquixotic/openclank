//! Canonical names are checked against retained native directory objects.

use std::ffi::OsStr;
#[cfg(not(target_os = "linux"))]
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oclank_core::record::MAX_IDENTITY_PATH_BYTES;

use super::Directory;

#[cfg(target_os = "linux")]
pub(crate) mod context;
pub(crate) mod directory_open;
pub(crate) mod discovery;
#[cfg(target_os = "linux")]
pub(crate) mod entry;
#[cfg(target_os = "linux")]
pub(crate) mod executable;
#[cfg(target_os = "linux")]
pub(crate) mod installation_plan;
#[cfg(target_os = "linux")]
pub(crate) mod kernel_target;
pub(crate) mod layout;
pub(crate) mod linked;
pub(crate) mod marker;
pub(crate) mod metadata;

#[cfg(target_os = "linux")]
pub(crate) mod mount_ancestors;
pub(crate) mod mount_path;
pub(crate) mod mount_table;
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported name profiles cannot produce native mount identities or query facts"
    )
)]
pub(crate) mod name_profile;
#[cfg(target_os = "linux")]
mod named_file;
pub(crate) mod native;
#[cfg(target_os = "linux")]
pub(crate) mod native_path;
#[cfg(target_os = "linux")]
mod object_metadata;
pub(crate) mod outside;
#[cfg(target_os = "linux")]
pub(crate) mod present_path;
#[cfg(target_os = "linux")]
pub(crate) mod procfs;
#[cfg(target_os = "linux")]
pub(crate) mod regular_file;
#[cfg(target_os = "linux")]
pub(crate) mod symlink;
#[cfg(target_os = "linux")]
pub(crate) mod system_directory;

/// Fixed failures in the operation's original directory dependency graph.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum VerificationError {
    #[error("directory verification storage is unavailable")]
    Storage,
    #[error("directory verification dependencies contain a cycle")]
    Cycle,
    #[error("directory verification dependency is missing")]
    MissingDependency,
    #[error("directory verification was cancelled")]
    Cancelled,
    #[error("directory verification exceeded its deadline")]
    TimedOut,
}

/// Why a directory cannot provide a current native identity proof.
#[derive(Debug, thiserror::Error)]
pub(crate) enum IdentityError {
    #[error("exact native directory identity is unsupported")]
    UnsupportedNativeIdentity,
    #[error("directory identity cannot be represented")]
    Unrepresentable,
    #[error("directory selection requires one normal component")]
    InvalidName,
    #[error("directory identity changed")]
    Changed,
    #[error(transparent)]
    Verification(#[from] VerificationError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A native directory anchor with a canonical name representable in session records.
pub(crate) struct DirectoryIdentity {
    native: Arc<native::NativeDirectory>,
    canonical: String,
}

impl DirectoryIdentity {
    /// Opens an invocation or locator target; canonical aliases are allowed.
    pub(crate) fn open(path: &Path) -> Result<Arc<Self>, IdentityError> {
        Self::bind(native::NativeDirectory::open(path)?)
    }

    /// Selects one real child directory without following its final link.
    pub(crate) fn open_child(self: &Arc<Self>, name: &OsStr) -> Result<Arc<Self>, IdentityError> {
        Self::bind(self.native.open_child(name)?)
    }

    /// Borrows the exact canonical UTF-8 spelling selected by this proof.
    pub(crate) fn recorded_path(&self) -> &str {
        &self.canonical
    }

    /// Borrows the held directory for confined relative I/O.
    pub(crate) fn directory(&self) -> &Directory {
        self.native.directory()
    }

    /// Rechecks the original selection, canonical name and parent chain.
    pub(crate) fn recheck(&self) -> Result<(), IdentityError> {
        self.native.recheck()
    }

    fn bind(native: Arc<native::NativeDirectory>) -> Result<Arc<Self>, IdentityError> {
        let canonical = native
            .canonical_path()
            .to_str()
            .ok_or(IdentityError::Unrepresentable)?;
        if canonical.is_empty()
            || canonical.len() > MAX_IDENTITY_PATH_BYTES
            || canonical.contains(['\0', '\r', '\n'])
        {
            return Err(IdentityError::Unrepresentable);
        }
        let canonical = canonical.to_owned();
        Ok(Arc::new(Self { native, canonical }))
    }
}

const fn supported() -> Result<(), IdentityError> {
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        Ok(())
    } else {
        Err(IdentityError::UnsupportedNativeIdentity)
    }
}

#[cfg(target_os = "linux")]
fn canonical_name(directory: &Directory) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;

    std::fs::read_link(format!("/proc/self/fd/{}", directory.0.as_raw_fd()))
}

#[cfg(target_os = "macos")]
fn canonical_name(directory: &Directory) -> io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let name = rustix::fs::getpath(&directory.0)?;
    Ok(PathBuf::from(OsString::from_vec(name.into_bytes())))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn canonical_name(_directory: &Directory) -> io::Result<PathBuf> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "native directory names are unavailable",
    ))
}

#[cfg(unix)]
fn same_directory(first: &Directory, second: &Directory) -> Result<bool, IdentityError> {
    use cap_fs_ext::MetadataExt;

    let first = first.0.dir_metadata()?;
    let second = second.0.dir_metadata()?;
    Ok(first.dev() == second.dev() && first.ino() == second.ino())
}

#[cfg(windows)]
const fn same_directory(_first: &Directory, _second: &Directory) -> Result<bool, IdentityError> {
    Err(IdentityError::UnsupportedNativeIdentity)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn same_file(first: &File, second: &File) -> Result<bool, IdentityError> {
    use std::os::unix::fs::MetadataExt;

    let first = first.metadata()?;
    let second = second.metadata()?;
    Ok(first.dev() == second.dev() && first.ino() == second.ino())
}

#[cfg(windows)]
const fn same_file(_first: &File, _second: &File) -> Result<bool, IdentityError> {
    Err(IdentityError::UnsupportedNativeIdentity)
}

#[cfg(test)]
mod tests;
