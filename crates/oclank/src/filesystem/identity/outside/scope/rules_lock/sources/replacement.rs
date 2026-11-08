//! Replacement preparation retains all original source observations under an exclusive rules lock.

#[cfg(target_os = "linux")]
use super::frame::PendingVerification;
use super::{SourceKind, SourceSet, SourcesError};
#[cfg(target_os = "linux")]
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::outside::private_file::PrivateFileError;
use crate::filesystem::identity::outside::private_file::pending::PendingFile;
use crate::filesystem::identity::outside::scope::creation::pending_name_with;
#[cfg(any(not(target_os = "linux"), test))]
use crate::filesystem::identity::outside::scope::rules_lock::RulesLock;
use crate::filesystem::identity::outside::scope::rules_lock::{RulesAccess, RulesLockError};
use crate::filesystem::identity::outside::source_snapshot::pending::{
    PendingSourceSnapshot, SyncedPendingSourceSnapshot,
};
use crate::filesystem::identity::outside::source_snapshot::{
    MAX_SOURCE_BYTES, SourceSnapshotError,
};
use std::ffi::OsStr;
#[cfg(any(not(target_os = "linux"), test))]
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

#[cfg(target_os = "linux")]
impl From<super::durability::rules::RulesDurabilityError> for ReplacementError {
    fn from(error: super::durability::rules::RulesDurabilityError) -> Self {
        match error {
            super::durability::rules::RulesDurabilityError::Sources(error) => Self::Sources(error),
            super::durability::rules::RulesDurabilityError::Native(error) => Self::Lock(error),
        }
    }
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
        #[cfg(target_os = "linux")]
        {
            self.prepare_owned(
                target,
                bytes,
                || pending_name_with(getrandom::fill),
                |sources| {
                    sources
                        .sync_rules(VerificationControl::unbounded())
                        .map_err(ReplacementError::from)
                },
                Self::recheck_preparation,
            )
        }
        #[cfg(not(target_os = "linux"))]
        self.prepare_with(
            target,
            bytes,
            || pending_name_with(getrandom::fill),
            RulesLock::sync_durable,
            Self::recheck,
        )
    }

    #[cfg(any(not(target_os = "linux"), test))]
    fn prepare_with(
        self,
        target: ReplacementTarget,
        bytes: Vec<u8>,
        name: impl FnOnce() -> Result<String, getrandom::Error>,
        durable: impl FnOnce(&mut RulesLock<'scope, 'binding>) -> Result<(), RulesLockError>,
        mut guard: impl FnMut(&mut Self) -> Result<(), SourcesError>,
    ) -> Result<PreparedReplacement<'sources, 'scope, 'binding>, ReplacementError> {
        self.prepare_owned(
            target,
            bytes,
            name,
            |sources| durable(sources.lock).map_err(ReplacementError::Lock),
            |sources, _| guard(sources),
        )
    }

    fn prepare_owned(
        mut self,
        target: ReplacementTarget,
        bytes: Vec<u8>,
        name: impl FnOnce() -> Result<String, getrandom::Error>,
        durable: impl FnOnce(&mut Self) -> Result<(), ReplacementError>,
        mut guard: impl FnMut(&mut Self, PreparationPending<'_>) -> Result<(), SourcesError>,
    ) -> Result<PreparedReplacement<'sources, 'scope, 'binding>, ReplacementError> {
        guard(&mut self, None)?;
        #[cfg(target_os = "linux")]
        let access = self.preparation_access()?;
        #[cfg(not(target_os = "linux"))]
        let access = self.lock.access()?;
        if access != RulesAccess::Exclusive {
            return Err(ReplacementError::ExclusiveRequired);
        }
        if bytes.len() > MAX_SOURCE_BYTES {
            return Err(SourceSnapshotError::TooLarge.into());
        }
        durable(&mut self)?;
        guard(&mut self, None)?;
        let name = name()?;
        guard(&mut self, None)?;
        #[cfg(target_os = "linux")]
        let pending = self.create_pending(OsStr::new(&name))?;
        #[cfg(not(target_os = "linux"))]
        let pending = match PendingFile::create_new(self.lock.namespace()?, OsStr::new(&name)) {
            Err(PrivateFileError::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(ReplacementError::PendingCollision);
            }
            result => result?,
        };
        #[cfg(target_os = "linux")]
        guard(
            &mut self,
            Some(PendingVerification::Unmaterialized(pending.checked())),
        )?;
        #[cfg(not(target_os = "linux"))]
        guard(&mut self, None)?;
        #[cfg(target_os = "linux")]
        let pending = self.write_pending(pending, bytes)?;
        #[cfg(not(target_os = "linux"))]
        let pending = PendingSourceSnapshot::write_new(pending, bytes)?;
        #[cfg(target_os = "linux")]
        guard(&mut self, Some(pending.verification()))?;
        #[cfg(not(target_os = "linux"))]
        guard(&mut self, None)?;
        #[cfg(target_os = "linux")]
        let snapshot = self.sync_pending(pending)?;
        #[cfg(not(target_os = "linux"))]
        let snapshot = pending.sync_file()?;
        #[cfg(target_os = "linux")]
        guard(&mut self, Some(snapshot.verification()))?;
        #[cfg(not(target_os = "linux"))]
        guard(&mut self, None)?;
        Ok(PreparedReplacement {
            sources: self,
            snapshot,
            target,
        })
    }
}

#[cfg(target_os = "linux")]
type PreparationPending<'pending> = Option<PendingVerification<'pending>>;
#[cfg(not(target_os = "linux"))]
type PreparationPending<'pending> = Option<&'pending PendingFile>;

#[cfg(target_os = "linux")]
mod creation;
mod installation;
#[cfg(target_os = "linux")]
mod preparation;

#[cfg(all(test, target_os = "linux"))]
mod tests;
