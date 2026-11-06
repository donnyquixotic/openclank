//! Held native objects prove procfs kind, mount and device/inode identity.

use std::io;
use std::os::fd::AsFd;

use rustix::fs::{AtFlags, FileType, Statx, StatxFlags};

use super::{MountIdentity, ProcfsError, VerificationControl};

pub(super) fn mount(fd: &impl AsFd) -> Result<MountIdentity, ProcfsError> {
    mount_controlled(fd, VerificationControl::unbounded())
}

pub(super) fn mount_controlled(
    fd: &impl AsFd,
    control: VerificationControl<'_>,
) -> Result<MountIdentity, ProcfsError> {
    let metadata = control.query(|| {
        rustix::fs::statx(
            fd,
            "",
            AtFlags::EMPTY_PATH | AtFlags::SYMLINK_NOFOLLOW,
            StatxFlags::MNT_ID,
        )
        .map_err(io::Error::from)
    })?;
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
    directory_controlled(fd, expected, VerificationControl::unbounded())
}

pub(super) fn directory_controlled(
    fd: &impl AsFd,
    expected: MountIdentity,
    control: VerificationControl<'_>,
) -> Result<(), ProcfsError> {
    require(fd, expected, FileType::Directory, control)
}

pub(super) fn regular(fd: &impl AsFd, expected: MountIdentity) -> Result<(), ProcfsError> {
    regular_controlled(fd, expected, VerificationControl::unbounded())
}

pub(super) fn regular_controlled(
    fd: &impl AsFd,
    expected: MountIdentity,
    control: VerificationControl<'_>,
) -> Result<(), ProcfsError> {
    require(fd, expected, FileType::RegularFile, control)
}

fn require(
    fd: &impl AsFd,
    expected: MountIdentity,
    kind: FileType,
    control: VerificationControl<'_>,
) -> Result<(), ProcfsError> {
    if control
        .query(|| rustix::fs::fstatfs(fd).map_err(io::Error::from))?
        .f_type
        != 0x9fa0
    {
        return Err(ProcfsError::Unsupported);
    }
    if mount_controlled(fd, control)? != expected {
        return Err(ProcfsError::Changed);
    }
    let metadata = control.query(|| rustix::fs::fstat(fd).map_err(io::Error::from))?;
    if FileType::from_raw_mode(metadata.st_mode) != kind {
        return Err(ProcfsError::WrongKind);
    }
    Ok(())
}

pub(super) fn same_object(first: &impl AsFd, next: &impl AsFd) -> Result<(), ProcfsError> {
    same_object_controlled(first, next, VerificationControl::unbounded())
}

pub(super) fn same_object_controlled(
    first: &impl AsFd,
    next: &impl AsFd,
    control: VerificationControl<'_>,
) -> Result<(), ProcfsError> {
    let first = control.query(|| rustix::fs::fstat(first).map_err(io::Error::from))?;
    let next = control.query(|| rustix::fs::fstat(next).map_err(io::Error::from))?;
    if first.st_dev != next.st_dev || first.st_ino != next.st_ino {
        return Err(ProcfsError::Changed);
    }
    Ok(())
}
