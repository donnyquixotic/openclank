//! Explicit ordinary-child absence retains original parent and native name without inventing a target.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::{
    EntryError, NativeDirectory, VerificationControl, copy_bytes, entry_length, open_entry,
    require_name,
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
        self.select_missing_entry_controlled(name, VerificationControl::bounded(deadline, cancel))
    }

    fn select_missing_entry_controlled(
        self: &Arc<Self>,
        name: &OsStr,
        control: VerificationControl<'_>,
    ) -> Result<MissingEntry, EntryError> {
        control.checkpoint()?;
        require_name(name)?;
        entry_length(self.canonical_path().as_os_str().as_bytes(), name)?;
        let selected = MissingEntry {
            parent: Arc::clone(self),
            name: copy_bytes(name.as_bytes())?,
        };
        selected.recheck_controlled(control, || Ok(()))?;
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
        self.recheck_controlled(
            VerificationControl::bounded(deadline, cancel),
            between_queries,
        )
    }

    fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
        between_queries: impl FnOnce() -> Result<(), EntryError>,
    ) -> Result<(), EntryError> {
        control.checkpoint()?;
        self.parent.recheck_controlled(control)?;
        control.checkpoint()?;
        control.query_owner(|| absence(&open_entry(&self.parent, &self.name)))?;
        between_queries()?;
        control.checkpoint()?;
        self.parent.recheck_controlled(control)?;
        control.checkpoint()?;
        control.query_owner(|| absence(&open_entry(&self.parent, &self.name)))?;
        control.checkpoint()?;
        self.parent.recheck_controlled(control)?;
        Ok(control.checkpoint()?)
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
