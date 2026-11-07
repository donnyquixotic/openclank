//! The initial directory profile queries ext-family objects and raw case-fold flags.

use std::io;
use std::os::fd::{AsFd, BorrowedFd};

use rustix::fs::{AtFlags, FileType, FsWord, Statx, StatxFlags};

use super::{MountIdentity, NameProfileError, NativeDirectory};
use crate::filesystem::identity::directory_open;
use crate::filesystem::identity::native::control::VerificationControl;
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
    directory_mount_controlled(directory, VerificationControl::unbounded())
}

/// Preserves the original control inputs across every identity and local profile query.
pub(super) fn directory_mount_controlled(
    directory: &NativeDirectory,
    control: VerificationControl<'_>,
) -> Result<MountIdentity, NameProfileError> {
    graph::verify_controlled(directory, control, |checked| {
        directory_mount_within(&checked, directory)
    })
}

/// Queries supported current profile facts using the enclosing original identity frame.
pub(super) fn directory_mount_within(
    checked: &CheckedDirectories<'_, '_>,
    directory: &NativeDirectory,
) -> Result<MountIdentity, NameProfileError> {
    directory_mount_query(checked, directory, directory_open::readable, flags, |fd| {
        mount(&fd)
    })
}

/// Applies the frame controls to one transient directory mount query.
pub(super) fn opened_directory_mount_within(
    checked: &CheckedDirectories<'_, '_>,
    directory: &crate::filesystem::Directory,
) -> Result<MountIdentity, NameProfileError> {
    checked.query(|| mount(&directory.0))
}

/// Reads only the pending builder's held-object profile under its original controls.
pub(super) fn directory_mount_pending(
    pending: crate::filesystem::identity::native::selection_walk::mount::PendingProfile<'_>,
) -> Result<MountIdentity, NameProfileError> {
    pending.query(|directory, control| {
        directory_mount_local(directory, control, directory_open::readable, flags, |fd| {
            mount(&fd)
        })
    })
}

fn directory_mount_query(
    checked: &CheckedDirectories<'_, '_>,
    directory: &NativeDirectory,
    reopen: impl FnOnce(&crate::filesystem::Directory) -> io::Result<cap_std::fs::File>,
    query_flags: impl FnOnce(&std::fs::File) -> Result<u32, NameProfileError>,
    query_mount: impl FnMut(BorrowedFd<'_>) -> Result<MountIdentity, NameProfileError>,
) -> Result<MountIdentity, NameProfileError> {
    checked.require(directory)?;
    directory_mount_local(
        directory.directory(),
        checked.controls(),
        reopen,
        query_flags,
        query_mount,
    )
}

fn directory_mount_local(
    directory: &crate::filesystem::Directory,
    control: VerificationControl<'_>,
    reopen: impl FnOnce(&crate::filesystem::Directory) -> io::Result<cap_std::fs::File>,
    query_flags: impl FnOnce(&std::fs::File) -> Result<u32, NameProfileError>,
    mut query_mount: impl FnMut(BorrowedFd<'_>) -> Result<MountIdentity, NameProfileError>,
) -> Result<MountIdentity, NameProfileError> {
    let held = &directory.0;
    let filesystem = query_io(control, || {
        rustix::fs::fstatfs(held).map_err(io::Error::from)
    })?;
    require_filesystem(filesystem.f_type)?;
    let original = query_io(control, || rustix::fs::fstat(held).map_err(io::Error::from))?;
    if FileType::from_raw_mode(original.st_mode) != FileType::Directory {
        return Err(NameProfileError::WrongKind);
    }
    let original_mount = control.query_owner(|| query_mount(held.as_fd()))?;
    let readable = query_io(control, || reopen(directory))?.into_std();
    let selected = query_io(control, || {
        rustix::fs::fstat(&readable).map_err(io::Error::from)
    })?;
    if original.st_dev != selected.st_dev
        || original.st_ino != selected.st_ino
        || control.query_owner(|| query_mount(readable.as_fd()))? != original_mount
    {
        return Err(NameProfileError::Changed);
    }
    require_flags(control.query_owner(|| query_flags(&readable))?)?;
    if control.query_owner(|| query_mount(held.as_fd()))? != original_mount {
        return Err(NameProfileError::Changed);
    }
    Ok(original_mount)
}

fn query_io<T>(
    control: VerificationControl<'_>,
    query: impl FnOnce() -> io::Result<T>,
) -> Result<T, NameProfileError> {
    control.query_owner(|| query().map_err(NameProfileError::from))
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
