//! Explicit ordinary-child absence retains original parent and native name without inventing a target.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::{
    EntryError, NativeDirectory, checkpoint, copy_bytes, entry_length, open_entry, require_name,
};

/// One originally missing child; no canonical target or explicit-read creation baseline is implied.
pub(crate) struct MissingEntry {
    parent: Arc<NativeDirectory>,
    name: OsString,
}

impl NativeDirectory {
    /// Positively observes one ordinary child absent without following final links.
    ///
    /// Only native `ENOENT` is absence. Present dangling or looping links, wrong kinds,
    /// access errors and changed parent selections never supply an absent result.
    pub(crate) fn select_missing_entry(
        self: &Arc<Self>,
        name: &OsStr,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<MissingEntry, EntryError> {
        checkpoint(deadline, cancel)?;
        require_name(name)?;
        entry_length(self.canonical_path().as_os_str().as_bytes(), name)?;
        let selected = MissingEntry {
            parent: Arc::clone(self),
            name: copy_bytes(name.as_bytes())?,
        };
        selected.recheck(deadline, cancel)?;
        Ok(selected)
    }
}

impl MissingEntry {
    /// Borrows the exact missing component; the supplied literal's intended spelling stays separate.
    pub(crate) fn name(&self) -> &OsStr {
        &self.name
    }

    /// Repeats original-parent checks and exact no-follow absence without adopting a new selection.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), EntryError> {
        self.recheck_with(deadline, cancel, || Ok(()))
    }

    fn recheck_with(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
        between_queries: impl FnOnce() -> Result<(), EntryError>,
    ) -> Result<(), EntryError> {
        checkpoint(deadline, cancel)?;
        self.parent.recheck()?;
        checkpoint(deadline, cancel)?;
        absence(&open_entry(&self.parent, &self.name))?;
        between_queries()?;
        checkpoint(deadline, cancel)?;
        self.parent.recheck()?;
        checkpoint(deadline, cancel)?;
        absence(&open_entry(&self.parent, &self.name))?;
        checkpoint(deadline, cancel)?;
        self.parent.recheck()?;
        checkpoint(deadline, cancel)
    }
}

fn absence(result: &rustix::io::Result<OwnedFd>) -> Result<(), EntryError> {
    match result {
        Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(error) => Err(io::Error::from(*error).into()),
        Ok(_) => Err(EntryError::Changed),
    }
}

#[cfg(test)]
mod tests;
