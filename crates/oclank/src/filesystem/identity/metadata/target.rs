//! A backlink alias must select the proved worktree locator's canonical slot and object.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use super::super::{IdentityError, supported};
use super::{LocatorFile, LocatorKind, MetadataError, same_file};

/// Why a backlink target cannot identify the retained worktree locator.
#[derive(Debug, thiserror::Error)]
pub(crate) enum BacklinkError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Metadata(#[from] MetadataError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("backlink requires an absolute target and a worktree locator")]
    InvalidTarget,
    #[error("backlink target identity changed or selects another canonical slot")]
    Changed,
}

/// A read-only retained target; aliases never replace the selected no-follow locator.
pub(crate) struct BacklinkTarget {
    file: File,
    path: PathBuf,
}

impl BacklinkTarget {
    /// Proves an absolute target resolves to the selected worktree locator slot and object.
    pub(crate) fn open(locator: &LocatorFile, path: &Path) -> Result<Self, BacklinkError> {
        supported()?;
        if !path.is_absolute() || !matches!(locator.kind, LocatorKind::Worktree) {
            return Err(BacklinkError::InvalidTarget);
        }
        let file = open_target(path)?;
        let selected = Self {
            file,
            path: path.to_owned(),
        };
        selected.recheck(locator)?;
        Ok(selected)
    }

    /// Rechecks the original alias and retained object against the real locator slot.
    pub(crate) fn recheck(&self, locator: &LocatorFile) -> Result<(), BacklinkError> {
        supported()?;
        if !matches!(locator.kind, LocatorKind::Worktree) {
            return Err(BacklinkError::InvalidTarget);
        }
        locator.metadata.recheck()?;
        let selected = open_target(&self.path)?;
        let canonical = canonical_name(&selected)?;
        self.check_named(locator, &selected, &canonical)?;
        locator.metadata.recheck()?;
        Ok(())
    }

    fn check_named(
        &self,
        locator: &LocatorFile,
        selected: &File,
        canonical: &Path,
    ) -> Result<(), BacklinkError> {
        let expected = Path::new(locator.metadata.parent.recorded_path()).join(".git");
        if canonical.as_os_str() != expected.as_os_str()
            || !same_file(&self.file, selected)?
            || !same_file(&locator.metadata.file, selected)?
        {
            return Err(BacklinkError::Changed);
        }
        let named = locator
            .metadata
            .parent
            .directory
            .open_regular(Path::new(".git"))?;
        if canonical_name(&named)?.as_os_str() != expected.as_os_str()
            || !same_file(selected, &named)?
        {
            return Err(BacklinkError::Changed);
        }
        Ok(())
    }
}

fn open_target(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        // An untrusted alias may resolve to a FIFO instead of a regular file.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular backlink target",
        ));
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
fn canonical_name(file: &File) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;

    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(target_os = "macos")]
fn canonical_name(file: &File) -> io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let name = rustix::fs::getpath(file)?;
    Ok(PathBuf::from(OsString::from_vec(name.into_bytes())))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn canonical_name(_file: &File) -> io::Result<PathBuf> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "native file names are unavailable",
    ))
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;
