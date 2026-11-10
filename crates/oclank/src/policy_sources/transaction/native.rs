//! Native source writes create private names and never read or rewrite the lock's contents.

use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use oclank_core::record::{DirectoryEffects, LockGuard};

use super::WriteEffects;
use crate::policy_sources::native::Native;

impl DirectoryEffects for Native {
    fn create_directory(&self, dir: &Path) -> io::Result<()> {
        let options = DirBuilder::new();
        #[cfg(unix)]
        let options = {
            use std::os::unix::fs::DirBuilderExt;
            let mut options = options;
            options.mode(0o700);
            options
        };
        options.create(dir)
    }
    fn sync_directory(&self, dir: &Path) -> io::Result<()> {
        crate::store::sync_dir(dir)
    }
}

fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

impl WriteEffects for Native {
    type File = File;
    fn try_lock(&self, path: &Path) -> io::Result<Option<LockGuard>> {
        match fs::metadata(path) {
            Ok(metadata) if !metadata.is_file() => return Err(io::ErrorKind::InvalidInput.into()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut options = private_options();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = options.read(true).create(true).truncate(false).open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        match file.try_lock() {
            Ok(()) => Ok(Some(Box::new(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn wait(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
    fn create_new(&self, path: &Path) -> io::Result<File> {
        private_options().create_new(true).open(path)
    }
    fn sync_file(&self, file: &File) -> io::Result<()> {
        file.sync_all()
    }
    fn sync_existing(&self, path: &Path) -> io::Result<()> {
        sync_existing(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }
}

#[cfg(not(windows))]
fn sync_existing(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    crate::filesystem::Directory::open(parent)?
        .open_regular(Path::new(name))?
        .sync_all()
}

#[cfg(windows)]
fn sync_existing(path: &Path) -> io::Result<()> {
    use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let dir = cap_std::fs::Dir::open_ambient_dir(parent, cap_std::ambient_authority())?;
    let mut options = cap_std::fs::OpenOptions::new();
    options.read(true).write(true).follow(FollowSymlinks::No);
    let file = dir.open_with(name, &options)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    file.sync_all()
}
