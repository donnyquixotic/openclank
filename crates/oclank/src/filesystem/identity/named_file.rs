//! One normal native component supplies a readonly regular handle without an owner or freshness proof.

use super::native::{control::VerificationControl, require_child_name};
use super::{Directory, IdentityError};
use rustix::fs::{Mode, OFlags};
use std::ffi::OsStr;
use std::fs::File;
use std::io;

/// Local native I/O remains distinct from identity/control failures for the requesting owner.
#[derive(Debug, thiserror::Error)]
pub(in crate::filesystem::identity) enum NamedFileError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Opens one regular no-follow child under actual controls; original object and owner checks remain required.
pub(in crate::filesystem::identity) fn open_regular_controlled(
    parent: &Directory,
    name: &OsStr,
    control: VerificationControl<'_>,
) -> Result<File, NamedFileError> {
    control.checkpoint()?;
    require_child_name(name)?;
    let selected = control.query_owner(|| {
        #[cfg(test)]
        super::directory_open::counter::record_entry();
        rustix::fs::openat(
            &parent.0,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(io::Error::from)
        .map_err(NamedFileError::Io)
    })?;
    if !control
        .query_owner(|| selected.metadata().map_err(NamedFileError::Io))?
        .is_file()
    {
        return Err(NamedFileError::Io(io::ErrorKind::InvalidInput.into()));
    }
    Ok(selected)
}
