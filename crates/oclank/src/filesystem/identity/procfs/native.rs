//! Held native objects prove procfs kind, mount and device/inode identity.

use std::io;
use std::os::fd::AsFd;

use rustix::fs::{AtFlags, FileType, Statx, StatxFlags};

use super::{MountIdentity, ProcfsError};

pub(super) fn mount(fd: &impl AsFd) -> Result<MountIdentity, ProcfsError> {
    let metadata = rustix::fs::statx(
        fd,
        "",
        AtFlags::EMPTY_PATH | AtFlags::SYMLINK_NOFOLLOW,
        StatxFlags::MNT_ID,
    )
    .map_err(io::Error::from)?;
    mount_identity(&metadata)
}

pub(super) const fn mount_identity(metadata: &Statx) -> Result<MountIdentity, ProcfsError> {
    if metadata.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(ProcfsError::Unsupported);
    }
    Ok(MountIdentity {
        id: metadata.stx_mnt_id,
        major: metadata.stx_dev_major,
        minor: metadata.stx_dev_minor,
    })
}

pub(super) fn directory(fd: &impl AsFd, expected: MountIdentity) -> Result<(), ProcfsError> {
    require(fd, expected, FileType::Directory)
}

pub(super) fn regular(fd: &impl AsFd, expected: MountIdentity) -> Result<(), ProcfsError> {
    require(fd, expected, FileType::RegularFile)
}

fn require(fd: &impl AsFd, expected: MountIdentity, kind: FileType) -> Result<(), ProcfsError> {
    if rustix::fs::fstatfs(fd).map_err(io::Error::from)?.f_type != 0x9fa0 {
        return Err(ProcfsError::Unsupported);
    }
    if mount(fd)? != expected {
        return Err(ProcfsError::Changed);
    }
    if FileType::from_raw_mode(rustix::fs::fstat(fd).map_err(io::Error::from)?.st_mode) != kind {
        return Err(ProcfsError::WrongKind);
    }
    Ok(())
}

pub(super) fn same_object(first: &impl AsFd, next: &impl AsFd) -> Result<(), ProcfsError> {
    let first = rustix::fs::fstat(first).map_err(io::Error::from)?;
    let next = rustix::fs::fstat(next).map_err(io::Error::from)?;
    if first.st_dev != next.st_dev || first.st_ino != next.st_ino {
        return Err(ProcfsError::Changed);
    }
    Ok(())
}
