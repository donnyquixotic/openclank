//! Fresh loads recollect after answers and publish no session until validation and baseline storage succeed.

use std::io;
use std::path::Path;

use oclank_core::permissions::{RuleLocation, SecretExclusions, SourceKind};
use oclank_core::record::{PermissionMode, Policy, PolicyTooLarge, SandboxState};
use oclank_core::redact::Redactor;

use super::transaction::document::{Acknowledgement, Relaxation, Restrictions};
use super::transaction::update::{self, BaselineResult, Budget, UpdateError};
use super::{Collected, LoadError, ReadError, Scope, Validated};

/// The initial durable policy and the cap subsequent permission changes must retain.
pub(crate) struct Loaded {
    pub(crate) policy: Policy,
    pub(crate) max_mode: PermissionMode,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

/// Presentation inputs are separate from authority and must be screened by the frontend.
pub(crate) enum Diagnostic {
    /// The untrusted decoded key; never its ignored value.
    IgnoredProjectKey(String),
    Inactive {
        kind: SourceKind,
        location: RuleLocation,
    },
}

/// A startup interaction never supplies authority until a matching fresh pass succeeds.
pub(crate) enum Consent {
    Accepted,
    Refused,
    Headless,
}

/// Safe source causes; neither source text nor prompt answers enter errors.
#[derive(Debug, thiserror::Error)]
pub(crate) enum StartError {
    #[error(transparent)]
    Read(#[from] ReadError),
    #[error(transparent)]
    Load(#[from] LoadError),
    #[error("{source}; largest contributing source: {largest:?}")]
    Budget {
        largest: SourceKind,
        source: PolicyTooLarge,
    },
    #[error(transparent)]
    Update(#[from] UpdateError),
    #[error("policy relaxation was not accepted")]
    Refused,
    #[error("policy relaxation requires acknowledgement; run interactively to review it")]
    Headless,
    #[error("policy relaxation interaction failed: {0}")]
    Interaction(#[from] io::Error),
}

/// Loads the selected inputs, asking only for lost Project restrictions and restarting after answers.
pub(crate) fn load(
    data: &Path,
    scope: Option<&Scope<'_>>,
    mode: PermissionMode,
    sandbox: &SandboxState,
    redactor: &Redactor,
    mut confirm: impl FnMut(&Relaxation, &Restrictions) -> io::Result<Consent>,
) -> Result<Loaded, StartError> {
    let held = SecretExclusions::default();
    let budget = Budget {
        mode,
        sandbox,
        held_exclusions: &held,
    };
    let mut acknowledged: Option<Acknowledgement> = None;
    loop {
        let collected = Collected::read(data, scope)?;
        let largest = largest(&collected);
        let sources = collected.validate(scope, redactor)?;
        let policy = sources
            .candidate(mode, sandbox.clone(), &held)
            .map_err(|source| StartError::Budget { largest, source })?;
        let max_mode = sources
            .get(SourceKind::Project)
            .map_or(PermissionMode::FullAuto, |source| source.max_mode);
        if let Some((loss, target)) = request(&sources, acknowledged.as_ref()) {
            drop(policy);
            drop(sources);
            drop(acknowledged.take());
            match confirm(&loss, &target)? {
                Consent::Accepted => acknowledged = Some(Acknowledgement::new(loss, target)),
                Consent::Refused => return Err(StartError::Refused),
                Consent::Headless => return Err(StartError::Headless),
            }
            continue;
        }
        if let Some(scope) = scope {
            #[cfg(test)]
            tests::before_baseline();
            match update::update_baseline(
                data,
                scope,
                &sources,
                redactor,
                &budget,
                acknowledged.as_ref(),
            )? {
                BaselineResult::Unchanged | BaselineResult::Written => {}
                BaselineResult::Reload { .. } => {
                    acknowledged = None;
                    continue;
                }
            }
        }
        return Ok(Loaded {
            policy,
            max_mode,
            diagnostics: diagnostics(&sources),
        });
    }
}

fn request(
    sources: &Validated,
    acknowledged: Option<&Acknowledgement>,
) -> Option<(Relaxation, Restrictions)> {
    let target = Restrictions::from_source(sources.get(SourceKind::Project));
    let previous = Restrictions::from_source(sources.get(SourceKind::Baseline));
    let loss = Relaxation::between(&previous, &target);
    (!loss.is_empty() && !acknowledged.is_some_and(|ack| ack.matches(&loss, &target)))
        .then_some((loss, target))
}

fn largest(sources: &Collected) -> SourceKind {
    [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Project,
    ]
    .into_iter()
    .max_by_key(|kind| sources.get(*kind).map_or(0, <[u8]>::len))
    .unwrap_or(SourceKind::Global)
}

fn diagnostics(sources: &Validated) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ] {
        if let Some(source) = sources.get(kind) {
            diagnostics.extend(
                source
                    .ignored_project_keys
                    .iter()
                    .cloned()
                    .map(Diagnostic::IgnoredProjectKey),
            );
            diagnostics.extend(
                source
                    .inactive
                    .iter()
                    .copied()
                    .map(|location| Diagnostic::Inactive { kind, location }),
            );
        }
    }
    diagnostics
}

#[cfg(test)]
mod tests;
