//! Native reads avoid opening device bodies and never wait on a substituted FIFO.

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use oclank_core::permissions::MAX_POLICY_SOURCE_BYTES;

use super::{Filesystem, Kind};

pub(super) struct Native;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn execute_access(path: &Path) -> io::Result<()> {
    rustix::fs::accessat(
        rustix::fs::CWD,
        path,
        rustix::fs::Access::EXEC_OK,
        rustix::fs::AtFlags::EACCESS,
    )
    .map_err(io::Error::from)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn execute_access(_path: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

impl Filesystem for Native {
    fn kind(&self, path: &Path, follow: bool) -> io::Result<Kind> {
        let metadata = if follow {
            fs::metadata(path)
        } else {
            fs::symlink_metadata(path)
        }?;
        Ok(if metadata.is_dir() {
            Kind::Directory
        } else if metadata.is_file() {
            Kind::File
        } else if metadata.is_symlink() {
            Kind::Link
        } else {
            Kind::Other
        })
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        fs::canonicalize(path)
    }

    fn read(&self, path: &Path, follow: bool) -> io::Result<Vec<u8>> {
        let file = if follow {
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NONBLOCK);
            }
            options.open(path)?
        } else {
            let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
            let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            crate::filesystem::Directory::open(parent)?.open_regular(Path::new(name))?
        };
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut bytes = Vec::new();
        file.take((MAX_POLICY_SOURCE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}
