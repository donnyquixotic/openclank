//! The initial directory profile queries ext-family objects and raw case-fold flags.

use std::io;
use std::os::fd::{AsFd, BorrowedFd};

use rustix::fs::{AtFlags, FileType, FsWord, Statx, StatxFlags};

use super::{MountIdentity, NameProfileError, NativeDirectory};
use crate::filesystem::identity::directory_open;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};

const EXT_FAMILY: FsWord = 0xef53;
const CASE_FOLD: u32 = 0x4000_0000;

/// Queries the actual directory after proving its readable flags handle is the same object.
///
/// No owner/private-mode constraint is imposed on ordinary repository directories.
/// These are current facts only: the caller still needs original-root confinement,
/// ancestor/operation rechecks and the separate complete root-mount evidence.
pub(crate) fn directory_mount(
    directory: &NativeDirectory,
) -> Result<MountIdentity, NameProfileError> {
    graph::verify(directory, |checked| {
        directory_mount_within(&checked, directory)
    })
}

fn directory_mount_within(
    checked: &CheckedDirectories<'_, '_>,
    directory: &NativeDirectory,
) -> Result<MountIdentity, NameProfileError> {
    directory_mount_query(checked, directory, directory_open::readable, flags, |fd| {
        mount(&fd)
    })
}

fn directory_mount_query(
    checked: &CheckedDirectories<'_, '_>,
    directory: &NativeDirectory,
    reopen: impl FnOnce(&crate::filesystem::Directory) -> io::Result<cap_std::fs::File>,
    query_flags: impl FnOnce(&std::fs::File) -> Result<u32, NameProfileError>,
    mut query_mount: impl FnMut(BorrowedFd<'_>) -> Result<MountIdentity, NameProfileError>,
) -> Result<MountIdentity, NameProfileError> {
    checked.require(directory)?;
    let held = &directory.directory().0;
    require_filesystem(rustix::fs::fstatfs(held).map_err(io::Error::from)?.f_type)?;
    let original = rustix::fs::fstat(held).map_err(io::Error::from)?;
    if FileType::from_raw_mode(original.st_mode) != FileType::Directory {
        return Err(NameProfileError::WrongKind);
    }
    let original_mount = query_mount(held.as_fd())?;
    let readable = reopen(directory.directory())?.into_std();
    let selected = rustix::fs::fstat(&readable).map_err(io::Error::from)?;
    if original.st_dev != selected.st_dev
        || original.st_ino != selected.st_ino
        || query_mount(readable.as_fd())? != original_mount
    {
        return Err(NameProfileError::Changed);
    }
    require_flags(query_flags(&readable)?)?;
    if query_mount(held.as_fd())? != original_mount {
        return Err(NameProfileError::Changed);
    }
    Ok(original_mount)
}

fn flags(readable: &std::fs::File) -> Result<u32, NameProfileError> {
    Ok(rustix::fs::ioctl_getflags(readable)
        .map_err(io::Error::from)?
        .bits())
}

fn mount(fd: &impl AsFd) -> Result<MountIdentity, NameProfileError> {
    let metadata = rustix::fs::statx(
        fd,
        "",
        AtFlags::EMPTY_PATH | AtFlags::SYMLINK_NOFOLLOW,
        StatxFlags::MNT_ID,
    )
    .map_err(io::Error::from)?;
    mount_identity(&metadata)
}

const fn mount_identity(metadata: &Statx) -> Result<MountIdentity, NameProfileError> {
    if metadata.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(NameProfileError::Unsupported);
    }
    Ok(MountIdentity {
        id: metadata.stx_mnt_id,
        major: metadata.stx_dev_major,
        minor: metadata.stx_dev_minor,
    })
}

const fn require_filesystem(kind: FsWord) -> Result<(), NameProfileError> {
    if kind == EXT_FAMILY {
        Ok(())
    } else {
        Err(NameProfileError::Unsupported)
    }
}

const fn require_flags(flags: u32) -> Result<(), NameProfileError> {
    if flags & CASE_FOLD == 0 {
        Ok(())
    } else {
        Err(NameProfileError::Unsupported)
    }
}

#[cfg(test)]
mod tests;
