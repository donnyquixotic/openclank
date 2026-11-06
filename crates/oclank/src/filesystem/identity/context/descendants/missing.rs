//! Exact missing-component selections retain original parents and the full prospective suffix.

use std::collections::TryReserveError;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::OwnedFd;
use std::time::Instant;

use oclank_core::record::MAX_IDENTITY_PATH_BYTES;
use rustix::fs::{Mode, OFlags};
use tokio_util::sync::CancellationToken;

use super::{ContextDirectory, ContextError, IdentityError, checkpoint, normal_name};

/// Why a requested path cannot retain an exact original missing-component selection.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MissingError {
    #[error("original missing component is now present")]
    Changed,
    #[error("prospective missing path is excluded")]
    Excluded,
    #[error("prospective missing path exceeds the native path bound")]
    TooLong,
    #[error("missing-path storage is unavailable")]
    Storage(#[from] TryReserveError),
    #[error(transparent)]
    Context(#[from] ContextError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A precise missing name and suffix, without permission or explicit-read baseline eligibility.
pub(crate) struct MissingSelection<'parent, 'root> {
    parent: &'parent ContextDirectory<'root>,
    missing: OsString,
    suffix: Vec<OsString>,
}

impl<'root> ContextDirectory<'root> {
    /// Checks the first component absent; `None` means excluded, never a missing-path result.
    ///
    /// Every component is normal and the full native path stays within the existing path bound.
    /// Existing intermediate directories must instead be selected through checked descent.
    pub(crate) fn select_missing(
        &self,
        names: &[&OsStr],
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Option<MissingSelection<'_, 'root>>, MissingError> {
        self.recheck(deadline, cancel)?;
        let (missing, suffix) = names
            .split_first()
            .ok_or(ContextError::Identity(IdentityError::InvalidName))?;
        if self.excludes_missing_names(names.iter().copied(), deadline, cancel)? {
            return Ok(None);
        }
        require_bound(self, names)?;
        let missing = copy_name(missing)?;
        let mut retained = Vec::new();
        retained.try_reserve_exact(suffix.len())?;
        for name in suffix {
            checkpoint(deadline, cancel)?;
            retained.push(copy_name(name)?);
        }
        let selected = MissingSelection {
            parent: self,
            missing,
            suffix: retained,
        };
        selected.recheck(deadline, cancel)?;
        Ok(Some(selected))
    }
}

impl MissingSelection<'_, '_> {
    /// Borrows the exact native missing name and requested suffix in their original order.
    pub(crate) fn names(&self) -> impl Iterator<Item = &OsStr> {
        std::iter::once(self.missing.as_os_str()).chain(self.suffix.iter().map(OsString::as_os_str))
    }

    /// Repeats the original parent/context, live name floors and precise first-name absence.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), MissingError> {
        if self
            .parent
            .excludes_missing_names(self.names(), deadline, cancel)?
        {
            return Err(MissingError::Excluded);
        }
        require_absent(self.parent, &self.missing)?;
        self.parent.recheck(deadline, cancel)?;
        checkpoint(deadline, cancel)?;
        require_absent(self.parent, &self.missing)?;
        self.parent.recheck(deadline, cancel)?;
        checkpoint(deadline, cancel)?;
        Ok(())
    }
}

fn require_bound(parent: &ContextDirectory<'_>, names: &[&OsStr]) -> Result<(), MissingError> {
    let base = parent
        .native()
        .canonical_path()
        .as_os_str()
        .as_encoded_bytes();
    let mut length = base.len();
    let mut separator = usize::from(!base.ends_with(b"/"));
    for name in names {
        normal_name(name)?;
        length = length
            .checked_add(separator)
            .and_then(|length| length.checked_add(name.as_encoded_bytes().len()))
            .filter(|length| *length <= MAX_IDENTITY_PATH_BYTES)
            .ok_or(MissingError::TooLong)?;
        separator = 1;
    }
    Ok(())
}

fn copy_name(name: &OsStr) -> Result<OsString, MissingError> {
    let mut retained = OsString::new();
    retained.try_reserve_exact(name.len())?;
    retained.push(name);
    Ok(retained)
}

fn require_absent(parent: &ContextDirectory<'_>, name: &OsStr) -> Result<(), MissingError> {
    absence(
        rustix::fs::openat(
            &parent.native().directory().0,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(io::Error::from),
    )
}

fn absence(result: io::Result<OwnedFd>) -> Result<(), MissingError> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err(MissingError::Changed),
    }
}

#[cfg(test)]
mod tests;
