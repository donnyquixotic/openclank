//! Asserted pending associations retain their scope and synced bytes before installation.

use std::ffi::OsStr;

use oclank_core::permissions::MAX_REPOSITORY_BINDING_BYTES;
use oclank_core::redact::Redactor;

use super::BindingScope;
use super::assertion::{AssertionError, BindingAssertion};
use crate::filesystem::identity::outside::binding_file::BindingFileError;
use crate::filesystem::identity::outside::binding_file::protected::ProtectedSnapshotError;
use crate::filesystem::identity::outside::binding_file::protected::pending::{
    PendingSnapshot, SyncedPendingSnapshot,
};
use crate::filesystem::identity::outside::private_file::PrivateFileError;
use crate::filesystem::identity::outside::private_file::pending::PendingFile;

/// Why an asserted first association cannot retain its synced pending bytes.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PreparationError {
    #[error(transparent)]
    Assertion(#[from] AssertionError),
    #[error(transparent)]
    Snapshot(#[from] ProtectedSnapshotError),
    #[error(transparent)]
    File(#[from] PrivateFileError),
    #[error(transparent)]
    Encode(#[from] serde_json::Error),
    #[error(transparent)]
    Entropy(#[from] getrandom::Error),
    #[error("the selected worktree already has an association")]
    AlreadyEstablished,
}

/// Synced original pending bytes and their asserted scope, without an installed association.
pub(crate) struct PreparedAssociation<'lock, 'consent> {
    scope: BindingScope<'lock>,
    snapshot: SyncedPendingSnapshot,
    assertion: &'consent BindingAssertion,
    redactor: &'consent Redactor,
}

impl<'lock> BindingScope<'lock> {
    /// Prepares exact v1 bytes under the original scope without installing an association.
    ///
    /// Failure consumes the scope and may leave an unused pending file. Only fresh startup or an
    /// eligible legacy upgrade may create; recorded-Git resume cannot replace a missing association.
    pub(crate) fn prepare_association<'consent>(
        self,
        assertion: &'consent BindingAssertion,
        redactor: &'consent Redactor,
    ) -> Result<PreparedAssociation<'lock, 'consent>, PreparationError> {
        self.prepare_with(
            assertion,
            redactor,
            || pending_name_with(getrandom::fill),
            |scope| {
                assertion
                    .require_current(scope, redactor)
                    .map_err(Into::into)
            },
        )
    }

    fn prepare_with<'consent>(
        mut self,
        assertion: &'consent BindingAssertion,
        redactor: &'consent Redactor,
        name: impl FnOnce() -> Result<String, getrandom::Error>,
        mut guard: impl FnMut(&mut Self) -> Result<(), PreparationError>,
    ) -> Result<PreparedAssociation<'lock, 'consent>, PreparationError> {
        guard(&mut self)?;
        if self.established {
            return Err(PreparationError::AlreadyEstablished);
        }
        let bytes = serde_json::to_vec(&self.binding)?;
        if bytes.len() > MAX_REPOSITORY_BINDING_BYTES {
            return Err(ProtectedSnapshotError::Read(BindingFileError::TooLarge).into());
        }
        let name = name()?;
        guard(&mut self)?;
        let file = PendingFile::create_new(self.lock.worktrees(), OsStr::new(&name))?;
        guard(&mut self)?;
        let pending = PendingSnapshot::write_new(file, bytes)?;
        guard(&mut self)?;
        let snapshot = pending.sync_file()?;
        guard(&mut self)?;
        Ok(PreparedAssociation {
            scope: self,
            snapshot,
            assertion,
            redactor,
        })
    }
}

/// Encodes a complete 128-bit random pending name without inspecting existing entries.
pub(super) fn pending_name_with(
    fill: impl FnOnce(&mut [u8]) -> Result<(), getrandom::Error>,
) -> Result<String, getrandom::Error> {
    let mut bytes = [0; 16];
    fill(&mut bytes)?;
    Ok(format!(".pending-{:032x}", u128::from_le_bytes(bytes)))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(test)]
mod names {
    use super::*;

    #[test]
    fn association_pending_name_retains_all_entropy_as_lowercase_hex()
    -> Result<(), getrandom::Error> {
        for (byte, pair) in [(0, "00"), (0xab, "ab"), (0xff, "ff")] {
            let name = pending_name_with(|bytes| {
                bytes.fill(byte);
                Ok(())
            })?;
            assert_eq!(name, format!(".pending-{}", pair.repeat(16)));
            assert_eq!(name.len(), 41);
        }
        Ok(())
    }

    #[test]
    fn association_pending_name_preserves_entropy_failures() {
        let error = pending_name_with(|bytes| {
            bytes.fill(0xab);
            Err(getrandom::Error::UNSUPPORTED)
        })
        .unwrap_err();
        assert_eq!(error, getrandom::Error::UNSUPPORTED);
    }
}

pub(crate) mod installation;
