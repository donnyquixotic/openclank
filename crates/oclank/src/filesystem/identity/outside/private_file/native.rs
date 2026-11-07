//! One normal native name can supply a regular read-only file, without a private or source proof.

use super::{Directory, PrivateFileError};
use crate::filesystem::identity::native::{control::VerificationControl, require_child_name};
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::path::Arg as _;
use std::ffi::OsStr;
use std::fs::File;
use std::io;

/// Opens one no-follow regular entry; its private binding, original object and bytes remain caller checks.
pub(super) fn open_regular_controlled(
    directory: &Directory,
    name: &OsStr,
    control: VerificationControl<'_>,
) -> Result<File, PrivateFileError> {
    control.checkpoint()?;
    require_child_name(name)?;
    let mode = control.query_owner(|| {
        rustix::fs::statat(&directory.0, name, AtFlags::SYMLINK_NOFOLLOW)
            .map(|metadata| metadata.st_mode)
            .map_err(io::Error::from)
            .map_err(PrivateFileError::Io)
    })?;
    if FileType::from_raw_mode(mode) != FileType::RegularFile {
        return Err(PrivateFileError::WrongKindOrSymlink);
    }
    let file = control.query_owner(|| {
        name.into_with_c_str(|name| {
            #[cfg(test)]
            crate::filesystem::identity::directory_open::counter::record_entry();
            rustix::fs::openat(
                &directory.0,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
        })
        .map(File::from)
        .map_err(io::Error::from)
        .map_err(PrivateFileError::Io)
    })?;
    if !control
        .query_owner(|| file.metadata().map_err(PrivateFileError::Io))?
        .is_file()
    {
        return Err(PrivateFileError::Io(io::ErrorKind::InvalidInput.into()));
    }
    Ok(file)
}

#[cfg(test)]
mod tests;
