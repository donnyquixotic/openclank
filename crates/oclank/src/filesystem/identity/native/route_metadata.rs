//! Pinned raw Linux metadata compares both original routes without allocating replacement descriptors.

use std::io;
use std::mem::size_of;
use std::path::Path;

use rustix::fs::{AtFlags, FileType, Statx, StatxFlags};

use super::{
    Directory, IdentityError, NativeDirectory, Selection, VerificationControl, canonical_name,
};

const REQUIRED: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::INO)
    .union(StatxFlags::MNT_ID);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum RouteMethod {
    Reopen,
    ExtMetadata,
}

// This representation witnesses the selected backend only for the exact pinned dependency.
pub(super) const fn raw_statx_backend() -> bool {
    cfg!(all(
        target_arch = "x86_64",
        target_pointer_width = "64",
        target_env = "gnu"
    )) && size_of::<rustix::io::Errno>() == size_of::<u16>()
        && size_of::<std::ffi::c_int>() == 4
}

pub(super) fn capture(
    directory: &Directory,
    control: VerificationControl<'_>,
) -> Result<RouteMethod, IdentityError> {
    capture_with(
        control,
        raw_statx_backend(),
        || {
            rustix::fs::fstatfs(&directory.0)
                .map(|stat| stat.f_type)
                .map_err(io::Error::from)
        },
        || rustix::fs::statx(&directory.0, "", AtFlags::EMPTY_PATH, REQUIRED),
    )
}

fn capture_with(
    control: VerificationControl<'_>,
    raw_backend: bool,
    filesystem: impl FnOnce() -> io::Result<rustix::fs::FsWord>,
    identity: impl FnOnce() -> Result<Statx, rustix::io::Errno>,
) -> Result<RouteMethod, IdentityError> {
    if !raw_backend {
        return Ok(RouteMethod::Reopen);
    }
    if control.query(filesystem)? != 0xef53 {
        return Ok(RouteMethod::Reopen);
    }
    let identity = control.query(|| match identity() {
        Ok(stat) => Ok(RouteIdentity::from_stat(&stat)),
        Err(rustix::io::Errno::NOSYS) => Ok(None),
        Err(error) => Err(io::Error::from(error)),
    })?;
    Ok(if identity.is_some() {
        RouteMethod::ExtMetadata
    } else {
        RouteMethod::Reopen
    })
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct RouteIdentity {
    directory: bool,
    device_major: u32,
    device_minor: u32,
    inode: u64,
    mount: u64,
}

impl RouteIdentity {
    fn from_stat(stat: &Statx) -> Option<Self> {
        (stat.stx_mask & REQUIRED.bits() == REQUIRED.bits()).then(|| Self {
            directory: FileType::from_raw_mode(u32::from(stat.stx_mode)) == FileType::Directory,
            device_major: stat.stx_dev_major,
            device_minor: stat.stx_dev_minor,
            inode: stat.stx_ino,
            mount: stat.stx_mnt_id,
        })
    }

    const fn same_object(self, other: Self) -> bool {
        self.directory
            && other.directory
            && self.device_major == other.device_major
            && self.device_minor == other.device_minor
            && self.inode == other.inode
    }

    const fn route_matches(self, other: Self) -> Result<bool, IdentityError> {
        if !self.same_object(other) {
            return Err(IdentityError::Changed);
        }
        Ok(self.mount == other.mount)
    }
}

#[derive(Clone, Copy)]
enum Query {
    Held,
    Selected,
    Canonical,
}

impl Query {
    fn run(self, original: &NativeDirectory) -> io::Result<Statx> {
        let stat = match self {
            Self::Held => {
                rustix::fs::statx(&original.directory.0, "", AtFlags::EMPTY_PATH, REQUIRED)
            }
            Self::Canonical => rustix::fs::statx(
                rustix::fs::CWD,
                &original.canonical,
                AtFlags::empty(),
                REQUIRED,
            ),
            Self::Selected => match &original.selection {
                Selection::Ambient(path) => {
                    rustix::fs::statx(rustix::fs::CWD, path, AtFlags::empty(), REQUIRED)
                }
                Selection::Child { parent, name } => rustix::fs::statx(
                    &parent.directory.0,
                    Path::new(name),
                    AtFlags::SYMLINK_NOFOLLOW,
                    REQUIRED,
                ),
                Selection::Parent { child } => {
                    rustix::fs::statx(&child.directory.0, "..", AtFlags::empty(), REQUIRED)
                }
            },
        };
        stat.map_err(io::Error::from)
    }
}

pub(super) fn check(
    original: &NativeDirectory,
    control: VerificationControl<'_>,
) -> Result<bool, IdentityError> {
    check_with(original, control, |query| query.run(original))
}

fn check_with(
    original: &NativeDirectory,
    control: VerificationControl<'_>,
    mut query: impl FnMut(Query) -> io::Result<Statx>,
) -> Result<bool, IdentityError> {
    let Some(held) = RouteIdentity::from_stat(&control.query(|| query(Query::Held))?) else {
        return Ok(false);
    };
    let before = control.query(|| canonical_name(&original.directory))?;
    for route in [Query::Selected, Query::Canonical] {
        let Some(selected) = RouteIdentity::from_stat(&control.query(|| query(route))?) else {
            return Ok(false);
        };
        if !held.route_matches(selected)? {
            return Ok(false);
        }
    }
    if before != original.canonical {
        return Err(IdentityError::Changed);
    }
    let Some(after) = RouteIdentity::from_stat(&control.query(|| query(Query::Held))?) else {
        return Ok(false);
    };
    if after != held {
        return Err(IdentityError::Changed);
    }
    if control.query(|| canonical_name(&original.directory))? != original.canonical {
        return Err(IdentityError::Changed);
    }
    control.checkpoint()?;
    Ok(true)
}

#[cfg(test)]
mod tests;
