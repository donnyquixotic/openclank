//! Fresh loads recollect after answers and publish no session until validation and baseline storage succeed.

use std::io;
use std::path::Path;

use oclank_core::permissions::{RuleLocation, SourceKind};
use oclank_core::record::{PermissionMode, Policy, PolicyTooLarge, SandboxState};
use oclank_core::redact::Redactor;

use super::transaction::document::{Relaxation, Restrictions};
use super::transaction::update::UpdateError;
use super::{LoadError, ReadError, Scope};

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
    let context = super::load::Context {
        mode,
        sandbox,
        current: None,
        activity: super::load::Activity::SafeBoundary,
    };
    let mut acknowledged = None;
    loop {
        match super::load::attempt(data, scope, &context, redactor, acknowledged.as_ref(), None)? {
            super::load::Attempt::Ready(ready) => return Ok(ready.loaded),
            super::load::Attempt::Restart => acknowledged = None,
            super::load::Attempt::Question(question) => {
                match confirm(&question.project.loss, &question.project.target)? {
                    Consent::Accepted => acknowledged = Some(question),
                    Consent::Refused => return Err(StartError::Refused),
                    Consent::Headless => return Err(StartError::Headless),
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
