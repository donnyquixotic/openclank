//! Installation borrows the active target and original untouched sources across the exact rename.

use super::super::{PreparedReplacement, ReplacementError, ReplacementTarget};
use super::{Observations, SourceSet, SourcesError};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::outside::scope::rules_lock::RulesLock;
use crate::filesystem::identity::outside::scope::rules_lock::sources::{
    SourceKind,
    frame::{SourceFacet, SourceVerification},
};
use crate::filesystem::identity::outside::source_snapshot::{
    SourceSnapshot,
    frame::SourceObservation,
    pending::{SyncedPendingSourceSnapshot, installation::source::InstallationObservation},
};
use crate::filesystem::identity::project_source::ProjectSource;

impl<'sources, 'scope, 'binding> PreparedReplacement<'sources, 'scope, 'binding> {
    pub(super) fn install_owned(
        mut self,
    ) -> Result<SourceSet<'sources, 'scope, 'binding>, ReplacementError> {
        self.sources
            .recheck_preparation(Some(self.snapshot.verification()))
            .map_err(|error| pending_error(self.target, error))?;
        let originals = self
            .sources
            .observations
            .take()
            .ok_or(SourcesError::Invalidated)?;
        let updated = originals.install_owned(self.sources.lock, self.target, self.snapshot)?;
        self.sources.observations = Some(updated);
        self.sources.recheck()?;
        self.sources.sync_durable()?;
        self.sources.recheck()?;
        Ok(self.sources)
    }
}

impl Observations {
    fn install_owned(
        self,
        lock: &mut RulesLock<'_, '_>,
        target: ReplacementTarget,
        pending: SyncedPendingSourceSnapshot,
    ) -> Result<Self, ReplacementError> {
        let Self {
            global,
            repository,
            baseline,
            mut project,
        } = self;
        let (original, other) = match target {
            ReplacementTarget::Repository => (repository, baseline),
            ReplacementTarget::Baseline => (baseline, repository),
        };
        let installed = install_selected(
            pending,
            original,
            target,
            lock,
            [&global, &other],
            &mut project,
        )?;
        let (repository, baseline) = match target {
            ReplacementTarget::Repository => (installed, other),
            ReplacementTarget::Baseline => (other, installed),
        };
        Ok(Self {
            global,
            repository,
            baseline,
            project,
        })
    }
}

fn install_selected(
    pending: SyncedPendingSourceSnapshot,
    original: SourceSnapshot,
    target: ReplacementTarget,
    lock: &mut RulesLock<'_, '_>,
    others: [&SourceSnapshot; 2],
    project: &mut ProjectSource,
) -> Result<SourceSnapshot, ReplacementError> {
    pending
        .install_for_sources(original, |observation: InstallationObservation<'_>| {
            check_observation(target, lock, others, project, observation)
                .map_err(ReplacementError::from)
        })
        .map_err(|error| match error {
            ReplacementError::File(source) => ReplacementError::Sources(SourcesError::Trusted {
                kind: target.kind(),
                source: source.into(),
            }),
            ReplacementError::Snapshot(source) => {
                ReplacementError::Sources(SourcesError::Trusted {
                    kind: target.kind(),
                    source,
                })
            }
            error @ (ReplacementError::Sources(_)
            | ReplacementError::Lock(_)
            | ReplacementError::Entropy(_)
            | ReplacementError::ExclusiveRequired
            | ReplacementError::PendingCollision) => error,
        })
}

fn pending_error(target: ReplacementTarget, error: SourcesError) -> SourcesError {
    match error {
        SourcesError::Pending(source) => SourcesError::Trusted {
            kind: target.kind(),
            source,
        },
        error => error,
    }
}

fn check_observation(
    target: ReplacementTarget,
    lock: &mut RulesLock<'_, '_>,
    others: [&SourceSnapshot; 2],
    project: &mut ProjectSource,
    observation: InstallationObservation<'_>,
) -> Result<(), SourcesError> {
    let (active, facet) = match observation {
        InstallationObservation::Before { original, pending } => {
            (original, SourceFacet::Pending(pending))
        }
        InstallationObservation::After {
            installed,
            bytes,
            retired,
            parent,
            pending_name,
        } => (
            SourceObservation::Present {
                file: installed,
                bytes,
            },
            SourceFacet::Installed {
                target,
                parent,
                pending_name,
                retired,
            },
        ),
    };
    let trusted = match target {
        ReplacementTarget::Repository => [
            (SourceKind::Global, others[0].observation()),
            (SourceKind::Repository, active),
            (SourceKind::Baseline, others[1].observation()),
        ],
        ReplacementTarget::Baseline => [
            (SourceKind::Global, others[0].observation()),
            (SourceKind::Repository, others[1].observation()),
            (SourceKind::Baseline, active),
        ],
    };
    SourceVerification::new(lock, trusted, project.verification(), facet)?
        .recheck(VerificationControl::unbounded())
        .map_err(|error| pending_error(target, error))
}

#[cfg(test)]
mod tests;
