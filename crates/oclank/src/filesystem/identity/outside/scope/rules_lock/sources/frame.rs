//! Complete source checks borrow original scope readers and all four retained source observations.

use super::{Observations, RulesLock, SourceKind, SourcesError};
use crate::filesystem::identity::native::{
    NativeDirectory, control::VerificationControl, graph::CheckedDirectories,
};
use crate::filesystem::identity::outside::binding_lock::BindingLock;
use crate::filesystem::identity::outside::private::{CheckedPrivateDirectory, PrivateError};
use crate::filesystem::identity::outside::private_file::{PrivateFile, PrivateFileError};
use crate::filesystem::identity::outside::scope::ScopeError;
use crate::filesystem::identity::outside::scope::rules_lock::{RulesLockError, RulesVerification};
use crate::filesystem::identity::outside::source_snapshot::frame::{
    SourceObservation, check_present,
};
use crate::filesystem::identity::project_source::{ProjectSourceError, ProjectVerification};

/// Original inputs only; the complete owner creates and closes its own fresh checked frame.
pub(in crate::filesystem::identity::outside) struct SourceVerification<'observations> {
    pub(in crate::filesystem::identity::outside) rules: RulesVerification<'observations>,
    pub(super) trusted: [(SourceKind, SourceObservation<'observations>); 3],
    project: ProjectVerification<'observations>,
    pending: Option<PendingVerification<'observations>>,
}

/// The original pending object before write, or its expected complete bytes after successful write.
#[derive(Clone, Copy)]
pub(in crate::filesystem::identity::outside) enum PendingVerification<'pending> {
    Unmaterialized(&'pending PrivateFile),
    Materialized {
        file: &'pending PrivateFile,
        bytes: &'pending [u8],
    },
}

impl<'pending> PendingVerification<'pending> {
    const fn file(self) -> &'pending PrivateFile {
        match self {
            Self::Unmaterialized(file) | Self::Materialized { file, .. } => file,
        }
    }
}

impl Observations {
    pub(super) fn recheck_controlled(
        &mut self,
        lock: &mut RulesLock<'_, '_>,
        control: VerificationControl<'_>,
    ) -> Result<(), SourcesError> {
        control
            .checkpoint()
            .map_err(PrivateError::from)
            .map_err(ScopeError::from)
            .map_err(RulesLockError::from)?;
        self.verification(lock)?.recheck(control)
    }

    /// Borrows all original source and lock inputs without retaining any successful check.
    pub(super) fn verification<'observations>(
        &'observations mut self,
        lock: &'observations mut RulesLock<'_, '_>,
    ) -> Result<SourceVerification<'observations>, SourcesError> {
        self.verification_pending(lock, None)
    }

    /// Borrows a pending phase alongside all original source and lock inputs.
    pub(super) fn verification_pending<'observations>(
        &'observations mut self,
        lock: &'observations mut RulesLock<'_, '_>,
        pending: Option<PendingVerification<'observations>>,
    ) -> Result<SourceVerification<'observations>, SourcesError> {
        Ok(SourceVerification {
            rules: lock.verification()?,
            trusted: [
                (SourceKind::Global, self.global.observation()),
                (SourceKind::Repository, self.repository.observation()),
                (SourceKind::Baseline, self.baseline.observation()),
            ],
            project: self.project.verification(),
            pending,
        })
    }
}

impl<'observations> SourceVerification<'observations> {
    /// Repeats a fresh complete original-source cut with no proof surviving its return.
    pub(super) fn recheck(&mut self, control: VerificationControl<'_>) -> Result<(), SourcesError> {
        self.rules.binding_lock().verify_source_set(self, control)
    }

    /// Requires all original trusted parents and the exact original binding/rules lock roles.
    pub(in crate::filesystem::identity::outside) fn require_owner(
        &mut self,
        lock: &BindingLock,
    ) -> Result<(), SourcesError> {
        self.rules.require_owner(lock)?;
        for (kind, source) in self.trusted {
            if !std::ptr::eq(self.rules.directory(), source.original_parent()) {
                return Err(SourcesError::Trusted {
                    kind,
                    source: PrivateFileError::Changed.into(),
                });
            }
        }
        if let Some(pending) = self.pending
            && !std::ptr::eq(self.rules.directory(), pending.file().parent().as_ref())
        {
            return Err(SourcesError::Pending(PrivateFileError::Changed.into()));
        }
        Ok(())
    }

    /// Borrows the original confined Project parent, retaining its independent selection edges.
    pub(in crate::filesystem::identity::outside) const fn project_parent(
        &self,
    ) -> &'observations NativeDirectory {
        self.project.parent()
    }

    /// Checks trusted sources in order, then Project; byte mismatch requires complete closing.
    pub(in crate::filesystem::identity::outside) fn recheck_within(
        &mut self,
        native: &CheckedDirectories<'_, '_>,
        private: &CheckedPrivateDirectory<'_, '_>,
    ) -> Result<Option<SourcesError>, SourcesError> {
        for (kind, source) in self.trusted {
            let equal = source
                .recheck_within(private)
                .map_err(|source| SourcesError::Trusted { kind, source })?;
            if !equal {
                return Ok(Some(SourcesError::Trusted {
                    kind,
                    source: super::SourceSnapshotError::Changed,
                }));
            }
        }
        if !self.project.recheck_within(native)? {
            return Ok(Some(ProjectSourceError::Changed.into()));
        }
        if let Some(pending) = self.pending {
            let equal = match pending {
                PendingVerification::Unmaterialized(file) => file
                    .recheck_within(private)
                    .map(|()| true)
                    .map_err(super::SourceSnapshotError::from),
                PendingVerification::Materialized { file, bytes } => {
                    check_present(file, bytes, private)
                }
            }
            .map_err(SourcesError::Pending)?;
            if !equal {
                return Ok(Some(SourcesError::Pending(
                    super::SourceSnapshotError::Changed,
                )));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
