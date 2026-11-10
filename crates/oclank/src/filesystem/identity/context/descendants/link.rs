//! A child's link text under a held directory, read from the link itself
//! without following it. Resolving the text is the consumer's; nothing here
//! opens what the link names.

use std::ffi::{OsStr, OsString};
use std::time::Instant;

use rustix::fs::{FileType, Mode, OFlags};
use tokio_util::sync::CancellationToken;

use super::ContextDirectory;
use crate::filesystem::identity::symlink::{SymlinkMetadata, SymlinkMetadataError};

impl ContextDirectory<'_> {
    /// The text of `name` when it is a symbolic link in this directory;
    /// `None` for any other kind and for a missing name.
    ///
    /// # Errors
    ///
    /// Returns [`SymlinkMetadataError`] when the entry could not be
    /// inspected or its text could not be read whole.
    pub(crate) fn link_text(
        &self,
        name: &OsStr,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Option<OsString>, SymlinkMetadataError> {
        let entry = match rustix::fs::openat(
            &self.native().directory().0,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(entry) => entry,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(error) => return Err(std::io::Error::from(error).into()),
        };
        let kind = rustix::fs::fstat(&entry).map_err(std::io::Error::from)?;
        if FileType::from_raw_mode(kind.st_mode) != FileType::Symlink {
            return Ok(None);
        }
        let link = SymlinkMetadata::observe(&entry, deadline, cancel)?;
        Ok(Some(link.target().to_owned()))
    }
}
