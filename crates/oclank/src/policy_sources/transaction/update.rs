//! Grant and baseline writes validate complete inputs while the source transaction holds its lock.

use std::path::Path;

use oclank_core::permissions::{
    DecodedSource, ParsedAllowRule, ProjectedSource, RuleLocation, SecretExclusions,
    SourceEnvelope, SourceKind, SourceProjectionError,
};
use oclank_core::record::{
    GrantDecline, PermissionMode, PolicyTooLarge, Rule, SandboxState, Stored,
};
use oclank_core::redact::Redactor;

use super::document::{self, Acknowledgement, DocumentError, Relaxation, Restrictions};
use super::{Target, Transaction, TransactionError};
use crate::policy_sources::{
    Collected, LoadError, ReadError, Scope, Validated, literal, native::Native,
};

/// Immutable policy context used to check both source and effective list budgets.
pub(crate) struct Budget<'a> {
    pub(crate) mode: PermissionMode,
    pub(crate) sandbox: &'a SandboxState,
    pub(crate) held_exclusions: &'a SecretExclusions,
}

impl Budget<'_> {
    fn check(&self, sources: &Validated) -> Result<(), PolicyTooLarge> {
        sources
            .candidate(self.mode, self.sandbox.clone(), self.held_exclusions)
            .map(|_| ())
    }
}

/// Source and native failures never close a pending grant as a decline.
#[derive(Debug, thiserror::Error)]
pub(crate) enum UpdateError {
    #[error(transparent)]
    Transaction(#[from] TransactionError),
    #[error(transparent)]
    Read(#[from] ReadError),
    #[error(transparent)]
    Load(#[from] LoadError),
    #[error(transparent)]
    Document(#[from] DocumentError),
    #[error(transparent)]
    ExistingPolicy(#[from] PolicyTooLarge),
    #[error("proposed rule's native classification failed: {0}")]
    Proposal(LoadError),
}

/// A baseline write either completed, needed no change, or requires a fresh acknowledgement.
pub(crate) enum BaselineResult {
    Unchanged,
    Written,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "Reload recomputes the comparison before asking for consent"
        )
    )]
    Reload {
        loss: Relaxation,
        target: Restrictions,
    },
}

fn project(
    kind: SourceKind,
    bytes: Option<&[u8]>,
    scope: &Scope<'_>,
    redactor: &Redactor,
) -> Result<Option<ProjectedSource>, LoadError> {
    SourceEnvelope::parse(kind, bytes)?
        .map(|envelope| project_fields(envelope.decode()?, scope, redactor))
        .transpose()
}

fn project_fields(
    fields: DecodedSource,
    scope: &Scope<'_>,
    redactor: &Redactor,
) -> Result<ProjectedSource, LoadError> {
    Ok(fields
        .screen_credentials(redactor)?
        .project_literals(redactor, |selector, field| {
            literal::classify(selector, field, Some(Path::new(scope.worktree)))
        })?)
}

/// Stores one normalized grant after source preflight; success follows file and directory sync.
pub(crate) fn store_rule(
    data: &Path,
    scope: &Scope<'_>,
    rule: &Rule,
    redactor: &Redactor,
    budget: &Budget<'_>,
) -> Result<Stored, UpdateError> {
    let tx = Transaction::open(&Native, data, scope, Target::Repository)?;
    let current = project(SourceKind::Repository, tx.original(), scope, redactor)?;
    let mut sources = Collected::for_grant(data, scope)?.validate(Some(scope), redactor)?;
    sources.set_repository(current);
    budget.check(&sources)?;
    sources.commands()?;
    let Ok(parsed) = ParsedAllowRule::decode(rule.0.clone()) else {
        return Ok(Stored::Declined(GrantDecline::Invalid));
    };
    let proposed = match project_fields(DecodedSource::proposed_rule(parsed), scope, redactor) {
        Ok(proposed) => proposed,
        Err(error) => return proposal_failure(error),
    };
    let mut rules = proposed.rules.into_iter();
    let proposal = rules.next().ok_or(DocumentError::Mismatch)?;
    if rules.next().is_some() {
        return Err(DocumentError::Mismatch.into());
    }
    if sources
        .get(SourceKind::Repository)
        .is_some_and(|source| source.rules.contains(&proposal))
    {
        tx.reuse()?;
        return Ok(Stored::Stored);
    }
    if sources.get(SourceKind::Repository).is_none() {
        sources.set_repository(project(
            SourceKind::Repository,
            Some(b"version=1\n"),
            scope,
            redactor,
        )?);
    }
    let destination = sources.repository_mut().ok_or(DocumentError::Mismatch)?;
    if !proposed.inactive.is_empty() {
        destination.inactive.push(RuleLocation {
            field: oclank_core::permissions::SourceField::Rule,
            index: destination.rules.len(),
        });
    }
    destination.rules.push(proposal);
    sources.commands()?;
    if budget.check(&sources).is_err() {
        return Ok(Stored::Declined(GrantDecline::NoRoom));
    }
    let text = document::repository(
        sources
            .get(SourceKind::Repository)
            .ok_or(DocumentError::Mismatch)?,
        redactor,
    )?;
    tx.replace(text.as_bytes())?;
    Ok(Stored::Stored)
}

const fn proposal_failure(error: LoadError) -> Result<Stored, UpdateError> {
    match error {
        LoadError::Credentials(_)
        | LoadError::Projection(SourceProjectionError::Credential { .. }) => {
            Ok(Stored::Declined(GrantDecline::Credential))
        }
        LoadError::Projection(SourceProjectionError::Literal { .. }) => {
            Err(UpdateError::Proposal(error))
        }
        LoadError::Envelope(_)
        | LoadError::Fields(_)
        | LoadError::Projection(
            SourceProjectionError::Commands(_)
            | SourceProjectionError::Protection(_)
            | SourceProjectionError::InvalidProjection { .. },
        ) => Ok(Stored::Declined(GrantDecline::Invalid)),
    }
}

/// Rechecks Baseline under the lock and returns unmatched loss after releasing it, without a write.
pub(crate) fn update_baseline(
    data: &Path,
    scope: &Scope<'_>,
    observed: &Validated,
    redactor: &Redactor,
    budget: &Budget<'_>,
    acknowledged: Option<&Acknowledgement>,
) -> Result<BaselineResult, UpdateError> {
    budget.check(observed)?;
    let target = Restrictions::from_source(observed.get(SourceKind::Project));
    let previous = Restrictions::from_source(observed.get(SourceKind::Baseline));
    if target == previous {
        return Ok(BaselineResult::Unchanged);
    }
    let tx = Transaction::open(&Native, data, scope, Target::Baseline)?;
    let current = project(SourceKind::Baseline, tx.original(), scope, redactor)?;
    let current = Restrictions::from_source(current.as_ref());
    let loss = Relaxation::between(&current, &target);
    if !loss.is_empty() && !acknowledged.is_some_and(|answer| answer.matches(&loss, &target)) {
        return Ok(BaselineResult::Reload { loss, target });
    }
    if current == target {
        if tx.original().is_none() {
            return Ok(BaselineResult::Unchanged);
        }
        tx.reuse()?;
    } else {
        tx.replace(document::baseline(&target, redactor)?.as_bytes())?;
    }
    Ok(BaselineResult::Written)
}

#[cfg(test)]
mod tests;
