//! Validated source projections form bounded candidates; acknowledgement and publication remain separate.

use oclank_core::permissions::{
    CommandRules, LiteralCommandSelector, LiteralProjection, ProjectedSource, SecretExclusions,
    SourceEnvelope, SourceEnvelopeError, SourceField, SourceFieldsError, SourceKind,
    SourceProjectionError, SourceScreenError, builtin_policy,
};
use oclank_core::record::{PermissionMode, Policy, PolicyTooLarge, SandboxState};
use oclank_core::redact::Redactor;

use super::Collected;
use super::literal::LiteralError;

#[derive(Debug, thiserror::Error)]
pub(crate) enum LoadError {
    #[error(transparent)]
    Envelope(#[from] SourceEnvelopeError),
    #[error(transparent)]
    Fields(#[from] SourceFieldsError),
    #[error(transparent)]
    Credentials(#[from] SourceScreenError),
    #[error(transparent)]
    Projection(#[from] SourceProjectionError<LiteralError>),
}

/// Whole-source projections retain baseline evidence and inactive positions without activating them.
pub(crate) struct Validated {
    sources: [Option<ProjectedSource>; 4],
}

impl Validated {
    /// Supplies the independently validated, locked Repository target omitted from collection.
    pub(super) fn set_repository(&mut self, source: Option<ProjectedSource>) {
        self.sources[1] = source;
    }

    /// Borrows the complete Repository projection for a checked grant append.
    pub(super) const fn repository_mut(&mut self) -> Option<&mut ProjectedSource> {
        self.sources[1].as_mut()
    }

    /// Consumes one collection pass; a failure exposes no partial source set.
    pub(super) fn collect(
        bytes: Collected,
        redactor: &Redactor,
        mut classify: impl FnMut(
            LiteralCommandSelector<'_>,
            SourceField,
        ) -> Result<LiteralProjection, LiteralError>,
    ) -> Result<Self, LoadError> {
        let mut sources = [const { None }; 4];
        for ((slot, bytes), kind) in sources.iter_mut().zip(bytes.sources).zip([
            SourceKind::Global,
            SourceKind::Repository,
            SourceKind::Baseline,
            SourceKind::Project,
        ]) {
            if let Some(envelope) = SourceEnvelope::parse(kind, bytes.as_deref())? {
                *slot = Some(
                    envelope
                        .decode()?
                        .screen_credentials(redactor)?
                        .project_literals(redactor, &mut classify)?,
                );
            }
        }
        Ok(Self { sources })
    }

    /// Borrows original-order projections for comparisons, warnings and runtime inactivity.
    pub(crate) const fn get(&self, kind: SourceKind) -> Option<&ProjectedSource> {
        let index = match kind {
            SourceKind::Global => 0,
            SourceKind::Repository => 1,
            SourceKind::Baseline => 2,
            SourceKind::Project => 3,
        };
        self.sources[index].as_ref()
    }

    /// Returns the canonical source union without restrictions retained from a durable policy.
    pub(super) fn source_exclusions(&self) -> SecretExclusions {
        [
            SourceKind::Global,
            SourceKind::Repository,
            SourceKind::Project,
        ]
        .into_iter()
        .filter_map(|kind| self.get(kind)?.secret_exclusions.as_ref())
        .fold(SecretExclusions::default(), |union, source| {
            union.union(source)
        })
    }

    /// Compiles current command authority without rereading sources or historical policy JSON.
    pub(crate) fn commands(&self) -> Result<CommandRules, LoadError> {
        CommandRules::from_sources(
            self.get(SourceKind::Global),
            self.get(SourceKind::Repository),
            self.get(SourceKind::Project),
        )
        .map_err(|error| LoadError::Projection(SourceProjectionError::Commands(error)))
    }

    /// Builds both bounded source and effective candidates, preserving held exclusions.
    /// Neither baseline comparison nor acknowledgement/publication happens here.
    pub(crate) fn candidate(
        &self,
        mode: PermissionMode,
        sandbox: SandboxState,
        held_exclusions: &SecretExclusions,
    ) -> Result<Policy, PolicyTooLarge> {
        let mut candidate = builtin_policy(mode, sandbox);
        for source in [SourceKind::Repository, SourceKind::Global]
            .into_iter()
            .filter_map(|kind| self.get(kind))
        {
            candidate.rules.extend_from_slice(&source.rules);
        }
        for source in [
            SourceKind::Global,
            SourceKind::Repository,
            SourceKind::Project,
        ]
        .into_iter()
        .filter_map(|kind| self.get(kind))
        {
            candidate.deny_rules.extend_from_slice(&source.deny);
            candidate
                .protected_paths
                .extend_from_slice(&source.protected_paths);
        }
        if let Some(project) = self.get(SourceKind::Project)
            && rank(project.max_mode) < rank(candidate.mode)
        {
            candidate.mode = project.max_mode;
        }
        let exclusions = self.source_exclusions();
        let effective_exclusions = exclusions.union(held_exclusions);
        candidate.secret_exclusions = Some(exclusions);
        candidate.validate_size()?;
        candidate.secret_exclusions = Some(effective_exclusions);
        candidate.validate_size()?;
        Ok(candidate)
    }
}

pub(super) const fn rank(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::ReadOnly => 0,
        PermissionMode::Ask => 1,
        PermissionMode::AutoEdit => 2,
        PermissionMode::FullAuto => 3,
    }
}

#[cfg(test)]
mod tests;
