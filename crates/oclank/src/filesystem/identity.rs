//! Canonical names are checked against retained native directory objects.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cap_fs_ext::DirExt;
use oclank_core::record::MAX_IDENTITY_PATH_BYTES;

use super::Directory;

pub(crate) mod layout;
#[cfg_attr(
    all(test, target_os = "macos"),
    expect(
        dead_code,
        reason = "Linked layouts require an unavailable exact backlink name proof"
    )
)]
pub(crate) mod linked;
pub(crate) mod marker;
pub(crate) mod metadata;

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
    Io(#[from] io::Error),
}

enum Selection {
    Ambient(PathBuf),
    Child {
        parent: Arc<DirectoryIdentity>,
        name: OsString,
    },
}

impl Selection {
    fn open(&self) -> io::Result<Directory> {
        match self {
            Self::Ambient(path) => Directory::open(path),
            Self::Child { parent, name } => {
                parent.directory.0.open_dir_nofollow(name).map(Directory)
            }
        }
    }

    fn check_parent(&self) -> Result<(), IdentityError> {
        match self {
            Self::Ambient(_) => Ok(()),
            Self::Child { parent, .. } => parent.recheck(),
        }
    }
}

/// A representable canonical name and its retained directory object.
pub(crate) struct DirectoryIdentity {
    directory: Directory,
    canonical: String,
    selection: Selection,
}

impl DirectoryIdentity {
    /// Opens an invocation or locator target; canonical aliases are allowed.
    pub(crate) fn open(path: &Path) -> Result<Arc<Self>, IdentityError> {
        supported()?;
        Self::bind(Selection::Ambient(path.to_owned()))
    }

    /// Selects one real child directory without following its final link.
    pub(crate) fn open_child(self: &Arc<Self>, name: &OsStr) -> Result<Arc<Self>, IdentityError> {
        supported()?;
        if Path::new(name).file_name() != Some(name) {
            return Err(IdentityError::InvalidName);
        }
        Self::bind(Selection::Child {
            parent: Arc::clone(self),
            name: name.to_owned(),
        })
    }

    /// Borrows the exact canonical UTF-8 spelling that this proof selected.
    pub(crate) fn recorded_path(&self) -> &str {
        &self.canonical
    }

    /// Rechecks the original selection, canonical name and parent chain.
    pub(crate) fn recheck(&self) -> Result<(), IdentityError> {
        supported()?;
        let selected = self.selection.open()?;
        let canonical = canonical_name(&selected)?;
        self.recheck_named(&selected, &canonical)
    }

    fn recheck_named(&self, selected: &Directory, canonical: &Path) -> Result<(), IdentityError> {
        if canonical != Path::new(&self.canonical) || !same_directory(&self.directory, selected)? {
            return Err(IdentityError::Changed);
        }
        let named = Directory::open(canonical)?;
        if canonical_name(&named)? != canonical || !same_directory(selected, &named)? {
            return Err(IdentityError::Changed);
        }
        self.selection.check_parent()
    }

    fn bind(selection: Selection) -> Result<Arc<Self>, IdentityError> {
        let directory = selection.open()?;
        let canonical = canonical_name(&directory)?;
        Self::bind_named(selection, directory, canonical)
    }

    fn bind_named(
        selection: Selection,
        directory: Directory,
        canonical: PathBuf,
    ) -> Result<Arc<Self>, IdentityError> {
        if !canonical.is_absolute() {
            return Err(IdentityError::Unrepresentable);
        }
        let named = Directory::open(&canonical)?;
        if canonical_name(&named)? != canonical || !same_directory(&directory, &named)? {
            return Err(IdentityError::Changed);
        }
        let canonical = canonical
            .into_os_string()
            .into_string()
            .map_err(|_| IdentityError::Unrepresentable)?;
        if canonical.is_empty()
            || canonical.len() > MAX_IDENTITY_PATH_BYTES
            || canonical.contains(['\0', '\r', '\n'])
        {
            return Err(IdentityError::Unrepresentable);
        }
        selection.check_parent()?;
        Ok(Arc::new(Self {
            directory,
            canonical,
            selection,
        }))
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

#[cfg(test)]
mod tests;
