//! Replacement preparation retains all original source observations under an exclusive rules lock.

use super::{SourceKind, SourceSet, SourcesError};
use crate::filesystem::identity::outside::private_file::PrivateFileError;
use crate::filesystem::identity::outside::private_file::pending::PendingFile;
use crate::filesystem::identity::outside::scope::creation::pending_name_with;
use crate::filesystem::identity::outside::scope::rules_lock::{
    RulesAccess, RulesLock, RulesLockError,
};
use crate::filesystem::identity::outside::source_snapshot::pending::{
    PendingSourceSnapshot, SyncedPendingSourceSnapshot,
};
use crate::filesystem::identity::outside::source_snapshot::{
    MAX_SOURCE_BYTES, SourceSnapshotError,
};
use std::ffi::OsStr;
use std::io;

/// The only trusted source slots an engine transaction may change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReplacementTarget {
    Repository,
    Baseline,
}

impl ReplacementTarget {
    /// Identifies the original observation consumed by installation.
    pub(crate) const fn kind(self) -> SourceKind {
        match self {
            Self::Repository => SourceKind::Repository,
            Self::Baseline => SourceKind::Baseline,
        }
    }
}

/// Why a source replacement cannot retain its complete original transaction.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ReplacementError {
    #[error(transparent)]
    Sources(#[from] SourcesError),
    #[error(transparent)]
    Lock(#[from] RulesLockError),
    #[error(transparent)]
    Snapshot(#[from] SourceSnapshotError),
    #[error(transparent)]
    File(#[from] PrivateFileError),
    #[error(transparent)]
    Entropy(#[from] getrandom::Error),
    #[error("source replacement requires an exclusive rules lock")]
    ExclusiveRequired,
    #[error("source pending name already exists")]
    PendingCollision,
}

/// A sealed pending object retaining its original complete source set and both locks.
///
/// No source slot has advanced and no authority or publication result is provided.
pub(crate) struct PreparedReplacement<'sources, 'scope, 'binding> {
    sources: SourceSet<'sources, 'scope, 'binding>,
    snapshot: SyncedPendingSourceSnapshot,
    target: ReplacementTarget,
}

impl<'sources, 'scope, 'binding> SourceSet<'sources, 'scope, 'binding> {
    /// Prepares bounded bytes with complete original-source guards around creation, write and sync.
    ///
    /// The caller first validates every source and reparses the proposed bytes for exact intended
    /// semantics. Equivalent content uses checked reuse durability instead. Failure consumes the
    /// transaction and may leave an unused pending file; no cleanup or automatic adoption occurs.
    pub(crate) fn prepare_replacement(
        self,
        target: ReplacementTarget,
        bytes: Vec<u8>,
    ) -> Result<PreparedReplacement<'sources, 'scope, 'binding>, ReplacementError> {
        self.prepare_with(
            target,
            bytes,
            || pending_name_with(getrandom::fill),
            RulesLock::sync_durable,
            Self::recheck,
        )
    }

    fn prepare_with(
        mut self,
        target: ReplacementTarget,
        bytes: Vec<u8>,
        name: impl FnOnce() -> Result<String, getrandom::Error>,
        durable: impl FnOnce(&mut RulesLock<'scope, 'binding>) -> Result<(), RulesLockError>,
        mut guard: impl FnMut(&mut Self) -> Result<(), SourcesError>,
    ) -> Result<PreparedReplacement<'sources, 'scope, 'binding>, ReplacementError> {
        guard(&mut self)?;
        if self.lock.access()? != RulesAccess::Exclusive {
            return Err(ReplacementError::ExclusiveRequired);
        }
        if bytes.len() > MAX_SOURCE_BYTES {
            return Err(SourceSnapshotError::TooLarge.into());
        }
        durable(self.lock)?;
        guard(&mut self)?;
        let name = name()?;
        guard(&mut self)?;
        let pending = match PendingFile::create_new(self.lock.namespace()?, OsStr::new(&name)) {
            Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(ReplacementError::PendingCollision);
            }
            result => result?,
        };
        guard(&mut self)?;
        let pending = PendingSourceSnapshot::write_new(pending, bytes)?;
        guard(&mut self)?;
        let snapshot = pending.sync_file()?;
        guard(&mut self)?;
        Ok(PreparedReplacement {
            sources: self,
            snapshot,
            target,
        })
    }
}

mod installation;

#[cfg(all(test, target_os = "linux"))]
mod tests;
