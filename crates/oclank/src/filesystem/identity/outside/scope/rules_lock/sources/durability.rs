//! Source-set durability repeats every trusted-file, binding and lock ancestor proof.

#[cfg(any(not(target_os = "linux"), test))]
use super::{SourceKind, SourceSnapshot, SourceSnapshotError};
use super::{SourceSet, SourcesError};
#[cfg(target_os = "linux")]
use crate::filesystem::identity::native::{
    control::VerificationControl, sync_directory_controlled,
};
#[cfg(any(not(target_os = "linux"), test))]
use crate::filesystem::identity::outside::scope::rules_lock::RulesLock;
#[cfg(any(not(target_os = "linux"), test))]
use crate::filesystem::identity::outside::scope::rules_lock::RulesLockError;

impl SourceSet<'_, '_, '_> {
    /// Repeats complete trusted-source, binding and rules-lock durability under the original locks.
    ///
    /// Every successful synchronization is followed by the complete original-source checks.
    /// Project input is rechecked but not synchronized. Semantic validation and publication
    /// remain separate; any failure permanently invalidates this set.
    pub(crate) fn sync_durable(&mut self) -> Result<(), SourcesError> {
        #[cfg(target_os = "linux")]
        {
            let control = VerificationControl::unbounded();
            self.sync_trusted_with(control, std::fs::File::sync_all, |directory| {
                sync_directory_controlled(directory.directory(), control)
            })
        }
        #[cfg(not(target_os = "linux"))]
        self.sync_with(SourceSnapshot::sync_durable, RulesLock::sync_durable)
    }
}

#[cfg(any(not(target_os = "linux"), test))]
impl<'scope, 'binding> SourceSet<'_, 'scope, 'binding> {
    fn sync_with(
        &mut self,
        source_sync: impl FnMut(&mut SourceSnapshot) -> Result<(), SourceSnapshotError>,
        lock_sync: impl FnOnce(&mut RulesLock<'scope, 'binding>) -> Result<(), RulesLockError>,
    ) -> Result<(), SourcesError> {
        self.sync_owned(source_sync, |_, lock| {
            lock_sync(lock).map_err(SourcesError::from)
        })
    }

    fn sync_owned(
        &mut self,
        mut source_sync: impl FnMut(&mut SourceSnapshot) -> Result<(), SourceSnapshotError>,
        lock_sync: impl FnOnce(
            &mut super::Observations,
            &mut RulesLock<'scope, 'binding>,
        ) -> Result<(), SourcesError>,
    ) -> Result<(), SourcesError> {
        let mut originals = self.observations.take().ok_or(SourcesError::Invalidated)?;
        originals.recheck(self.lock)?;
        source_sync(&mut originals.global).map_err(|source| SourcesError::Trusted {
            kind: SourceKind::Global,
            source,
        })?;
        originals.recheck(self.lock)?;
        source_sync(&mut originals.repository).map_err(|source| SourcesError::Trusted {
            kind: SourceKind::Repository,
            source,
        })?;
        originals.recheck(self.lock)?;
        source_sync(&mut originals.baseline).map_err(|source| SourcesError::Trusted {
            kind: SourceKind::Baseline,
            source,
        })?;
        originals.recheck(self.lock)?;
        lock_sync(&mut originals, self.lock)?;
        originals.recheck(self.lock)?;
        self.observations = Some(originals);
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity::outside) mod rules;

#[cfg(target_os = "linux")]
mod trusted;
