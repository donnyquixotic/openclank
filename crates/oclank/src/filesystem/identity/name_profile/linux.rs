//! The initial directory profile queries ext-family objects and raw case-fold flags.

use std::io;
use std::os::fd::AsFd;

use rustix::fs::{AtFlags, FileType, FsWord, Statx, StatxFlags};

use super::{MountIdentity, NameProfileError, NativeDirectory};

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
    directory.recheck()?;
    let held = &directory.directory().0;
    require_filesystem(rustix::fs::fstatfs(held).map_err(io::Error::from)?.f_type)?;
    let original = rustix::fs::fstat(held).map_err(io::Error::from)?;
    if FileType::from_raw_mode(original.st_mode) != FileType::Directory {
        return Err(NameProfileError::WrongKind);
    }
    let original_mount = mount(held)?;
    let readable = held.open(".")?.into_std();
    let selected = rustix::fs::fstat(&readable).map_err(io::Error::from)?;
    if original.st_dev != selected.st_dev
        || original.st_ino != selected.st_ino
        || mount(&readable)? != original_mount
    {
        return Err(NameProfileError::Changed);
    }
    require_flags(
        rustix::fs::ioctl_getflags(&readable)
            .map_err(io::Error::from)?
            .bits(),
    )?;
    if mount(held)? != original_mount {
        return Err(NameProfileError::Changed);
    }
    directory.recheck()?;
    Ok(original_mount)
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
