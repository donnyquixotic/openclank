//! A selected directory's entries, read from its held handle: names and
//! their own kinds, never following a link, without opening any entry.

use std::ffi::OsString;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::{ContextDirectory, ContextError, checkpoint};

/// The most entries one listing reads; a directory with more is cut.
pub(crate) const MAX_ENTRIES: usize = 100_000;

/// What an entry is, as the directory reports it without following links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Directory,
    File,
    /// A symbolic link, which only its consumer may resolve.
    Link,
    /// A socket, FIFO, device or anything else.
    Other,
}

/// A directory's entries in no particular order, and whether reading
/// stopped at [`MAX_ENTRIES`].
pub(crate) struct Entries {
    pub(crate) entries: Vec<(OsString, EntryKind)>,
    pub(crate) cut: bool,
}

impl ContextDirectory<'_> {
    /// Reads this directory's entries, rechecking it before and after.
    pub(crate) fn entries(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Entries, ContextError> {
        self.recheck(deadline, cancel)?;
        let mut entries = Vec::new();
        let mut cut = false;
        for entry in self
            .native()
            .directory()
            .0
            .entries()
            .map_err(|error| ContextError::Identity(error.into()))?
        {
            if entries.len() == MAX_ENTRIES {
                cut = true;
                break;
            }
            if entries.len() % 256 == 0 {
                checkpoint(deadline, cancel)?;
            }
            let entry = entry.map_err(|error| ContextError::Identity(error.into()))?;
            let kind = match entry.file_type() {
                Ok(kind) if kind.is_dir() => EntryKind::Directory,
                Ok(kind) if kind.is_file() => EntryKind::File,
                Ok(kind) if kind.is_symlink() => EntryKind::Link,
                Ok(_) => EntryKind::Other,
                Err(error) => return Err(ContextError::Identity(error.into())),
            };
            entries.push((entry.file_name(), kind));
        }
        self.recheck(deadline, cancel)?;
        Ok(Entries { entries, cut })
    }
}
