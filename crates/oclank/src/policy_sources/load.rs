//! Each load attempt drops its complete source pass before returning a question or a bounded policy.

use std::io;
use std::path::Path;

use oclank_core::permissions::{SecretExclusions, SourceKind};
use oclank_core::record::{PermissionMode, SandboxState};
use oclank_core::redact::Redactor;

use super::start::{Consent, Diagnostic, Loaded, StartError};
use super::transaction::document::{Acknowledgement, Relaxation, Restrictions};
use super::transaction::update::{self, BaselineResult, Budget};
use super::{Collected, Scope, Validated};

mod comparison;
use comparison::{Change, CurrentChange};
pub(crate) use comparison::{Current, Deferred, Question};

/// Only a root boundary with no proceeding root/child work permits exclusion removal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Activity {
    SafeBoundary,
    Active,
}

/// Policy evidence is explicit; the fixed source scope is supplied separately by the caller.
pub(crate) struct Context<'a> {
    pub(crate) mode: PermissionMode,
    pub(crate) sandbox: &'a SandboxState,
    pub(crate) current: Option<Current<'a>>,
    pub(crate) activity: Activity,
}

/// A caller installs the candidate and deferred consent together after durable publication.
pub(crate) struct Ready {
    pub(crate) loaded: Loaded,
    pub(crate) deferred: Option<Deferred>,
}

/// An attempt never retains source bytes, a candidate or a lock while awaiting an answer.
pub(crate) enum Attempt {
    Ready(Ready),
    Question(Question),
    /// The locked baseline acquired new loss; discard consent and recollect every source.
    Restart,
}

/// Completes a load, recollecting after each answer or locked baseline change.
pub(crate) fn complete(
    data: &Path,
    scope: Option<&Scope<'_>>,
    context: &Context<'_>,
    redactor: &Redactor,
    deferred: Option<&Deferred>,
    mut confirm: impl FnMut(&Question) -> io::Result<Consent>,
) -> Result<Ready, StartError> {
    let mut acknowledged = None;
    loop {
        match attempt(
            data,
            scope,
            context,
            redactor,
            acknowledged.as_ref(),
            deferred,
        )? {
            Attempt::Ready(ready) => return Ok(ready),
            Attempt::Restart => acknowledged = None,
            Attempt::Question(question) => match confirm(&question)? {
                Consent::Accepted => acknowledged = Some(question),
                Consent::Refused => return Err(StartError::Refused),
                Consent::Headless => return Err(StartError::Headless),
            },
        }
    }
}

/// Recollects sources and checks both comparisons before any baseline or policy publication.
/// The caller serves prompts, clears consent on refusal/failure, and recollects after acceptance.
/// A live caller also rejects results when its policy, cap or root activity changed meanwhile.
pub(crate) fn attempt(
    data: &Path,
    scope: Option<&Scope<'_>>,
    context: &Context<'_>,
    redactor: &Redactor,
    acknowledged: Option<&Question>,
    deferred: Option<&Deferred>,
) -> Result<Attempt, StartError> {
    let empty = SecretExclusions::default();
    let held = if context.activity == Activity::Active {
        context
            .current
            .and_then(|current| current.policy.secret_exclusions.as_ref())
            .unwrap_or(&empty)
    } else {
        &empty
    };
    let collected = Collected::read(data, scope)?;
    let largest = largest(&collected);
    let sources = collected.validate(scope, redactor)?;
    let policy = sources
        .candidate(context.mode, context.sandbox.clone(), held)
        .map_err(|source| StartError::Budget { largest, source })?;
    let max_mode = sources
        .get(SourceKind::Project)
        .map_or(PermissionMode::FullAuto, |source| source.max_mode);
    let current = CurrentChange::new(
        context.current,
        &policy,
        max_mode,
        sources.source_exclusions(),
    );
    let target = Restrictions::from_source(sources.get(SourceKind::Project));
    let previous = Restrictions::from_source(sources.get(SourceKind::Baseline));
    let question = Question {
        exclusions_acknowledged: deferred.is_some_and(|deferred| deferred.matches(&current)),
        current,
        project: Change {
            loss: Relaxation::between(&previous, &target),
            target,
        },
        activity: context.activity,
    };
    if question.required() && acknowledged != Some(&question) {
        return Ok(Attempt::Question(question));
    }
    let deferred = question.deferred();
    if let Some(scope) = scope {
        #[cfg(test)]
        super::start::tests::before_baseline();
        let budget = Budget {
            mode: context.mode,
            sandbox: context.sandbox,
            held_exclusions: held,
        };
        let answer = Acknowledgement::new(question.project.loss, question.project.target);
        match update::update_baseline(data, scope, &sources, redactor, &budget, Some(&answer))? {
            BaselineResult::Unchanged | BaselineResult::Written => {}
            BaselineResult::Reload { .. } => return Ok(Attempt::Restart),
        }
    }
    Ok(Attempt::Ready(Ready {
        loaded: Loaded {
            policy,
            max_mode,
            diagnostics: diagnostics(&sources),
        },
        deferred,
    }))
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
