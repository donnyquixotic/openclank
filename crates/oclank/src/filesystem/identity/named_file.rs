//! One normal native component supplies a readonly regular handle without an owner or freshness proof.

use super::native::{control::VerificationControl, require_child_name};
use super::{Directory, IdentityError};
use rustix::fs::{Mode, OFlags};
use rustix::path::Arg as _;
use std::ffi::OsStr;
use std::fs::File;
use std::io;

/// Local native I/O remains distinct from identity/control failures for the requesting owner.
#[derive(Debug, thiserror::Error)]
pub(in crate::filesystem::identity) enum NamedFileError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    OpenIo(io::Error),
    #[error(transparent)]
    MetadataIo(io::Error),
}

/// Opens one regular no-follow child under actual controls; original object and owner checks remain required.
pub(in crate::filesystem::identity) fn open_regular_controlled(
    parent: &Directory,
    name: &OsStr,
    control: VerificationControl<'_>,
) -> Result<File, NamedFileError> {
    open_with_metadata(parent, name, control, File::metadata)
}

fn open_with_metadata(
    parent: &Directory,
    name: &OsStr,
    control: VerificationControl<'_>,
    metadata: impl FnOnce(&File) -> io::Result<std::fs::Metadata>,
) -> Result<File, NamedFileError> {
    control.checkpoint()?;
    require_child_name(name)?;
    let selected = control.query_owner(|| {
        name.into_with_c_str(|name| {
            #[cfg(test)]
            super::directory_open::counter::record_entry();
            rustix::fs::openat(
                &parent.0,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
        })
        .map(File::from)
        .map_err(io::Error::from)
        .map_err(NamedFileError::OpenIo)
    })?;
    if !control
        .query_owner(|| metadata(&selected).map_err(NamedFileError::MetadataIo))?
        .is_file()
    {
        return Err(NamedFileError::MetadataIo(
            io::ErrorKind::InvalidInput.into(),
        ));
    }
    Ok(selected)
}

#[cfg(test)]
pub(super) fn open_regular_with_metadata_error(
    parent: &Directory,
    name: &OsStr,
    control: VerificationControl<'_>,
    error: io::Error,
) -> Result<File, NamedFileError> {
    open_with_metadata(parent, name, control, |_| Err(error))
}
