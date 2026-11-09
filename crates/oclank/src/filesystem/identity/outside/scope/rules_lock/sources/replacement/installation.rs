//! Installation advances exactly one original source slot and repeats complete updated durability.

#[cfg(any(not(target_os = "linux"), test))]
use super::ReplacementTarget;
use super::{PreparedReplacement, ReplacementError};
use crate::filesystem::identity::outside::scope::rules_lock::sources::{
    Observations, SourceSet, SourcesError,
};
#[cfg(any(not(target_os = "linux"), test))]
use crate::filesystem::identity::outside::source_snapshot::pending::SyncedPendingSourceSnapshot;
#[cfg(any(not(target_os = "linux"), test))]
use crate::filesystem::identity::outside::source_snapshot::{SourceSnapshot, SourceSnapshotError};

impl<'sources, 'scope, 'binding> PreparedReplacement<'sources, 'scope, 'binding> {
    /// Installs the sealed original object and makes the complete updated source transaction durable.
    ///
    /// Only the selected Repository or Baseline slot advances. Failure consumes the transaction,
    /// possibly leaving visible new bytes, without rollback or publication. Semantic validation,
    /// acknowledgements and fresh policy activation remain separate caller obligations.
    pub(crate) fn install(self) -> Result<SourceSet<'sources, 'scope, 'binding>, ReplacementError> {
        #[cfg(target_os = "linux")]
        {
            self.install_owned()
        }
        #[cfg(not(target_os = "linux"))]
        self.install_with(
            SyncedPendingSourceSnapshot::install_observed,
            SourceSet::recheck,
            SourceSet::sync_durable,
        )
    }

    #[cfg(any(not(target_os = "linux"), test))]
    fn install_with(
        mut self,
        install: impl FnOnce(
            SyncedPendingSourceSnapshot,
            SourceSnapshot,
        ) -> Result<SourceSnapshot, SourceSnapshotError>,
        mut guard: impl FnMut(&mut SourceSet<'sources, 'scope, 'binding>) -> Result<(), SourcesError>,
        durable: impl FnOnce(&mut SourceSet<'sources, 'scope, 'binding>) -> Result<(), SourcesError>,
    ) -> Result<SourceSet<'sources, 'scope, 'binding>, ReplacementError> {
        guard(&mut self.sources)?;
        let originals = self
            .sources
            .observations
            .take()
            .ok_or(SourcesError::Invalidated)?;
        let updated = originals.install_target(self.target, self.snapshot, install)?;
        self.sources.observations = Some(updated);
        guard(&mut self.sources)?;
        durable(&mut self.sources)?;
        guard(&mut self.sources)?;
        Ok(self.sources)
    }
}

#[cfg(any(not(target_os = "linux"), test))]
impl Observations {
    fn install_target(
        self,
        target: ReplacementTarget,
        pending: SyncedPendingSourceSnapshot,
        install: impl FnOnce(
            SyncedPendingSourceSnapshot,
            SourceSnapshot,
        ) -> Result<SourceSnapshot, SourceSnapshotError>,
    ) -> Result<Self, SourcesError> {
        let Self {
            global,
            repository,
            baseline,
            project,
        } = self;
        let advance = |original| {
            install(pending, original).map_err(|source| SourcesError::Trusted {
                kind: target.kind(),
                source,
            })
        };
        match target {
            ReplacementTarget::Repository => Ok(Self {
                global,
                repository: advance(repository)?,
                baseline,
                project,
            }),
            ReplacementTarget::Baseline => Ok(Self {
                global,
                repository,
                baseline: advance(baseline)?,
                project,
            }),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(target_os = "linux")]
mod source;
