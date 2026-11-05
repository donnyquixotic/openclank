//! Source-set durability repeats every trusted-file, binding and lock ancestor proof.

use super::{SourceKind, SourceSet, SourceSnapshot, SourceSnapshotError, SourcesError};
use crate::filesystem::identity::outside::scope::rules_lock::{RulesLock, RulesLockError};

impl<'scope, 'binding> SourceSet<'_, 'scope, 'binding> {
    /// Repeats complete trusted-source, binding and rules-lock durability under the original locks.
    ///
    /// Every successful synchronization is followed by the complete original-source checks.
    /// Project input is rechecked but not synchronized. Semantic validation and publication
    /// remain separate; any failure permanently invalidates this set.
    pub(crate) fn sync_durable(&mut self) -> Result<(), SourcesError> {
        self.sync_with(SourceSnapshot::sync_durable, RulesLock::sync_durable)
    }

    fn sync_with(
        &mut self,
        mut source_sync: impl FnMut(&mut SourceSnapshot) -> Result<(), SourceSnapshotError>,
        lock_sync: impl FnOnce(&mut RulesLock<'scope, 'binding>) -> Result<(), RulesLockError>,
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
        lock_sync(self.lock)?;
        originals.recheck(self.lock)?;
        self.observations = Some(originals);
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
