//! Prompt values distinguish live restrictions, Project evidence and deferred exclusion consent.

use oclank_core::permissions::SecretExclusions;
use oclank_core::record::{PermissionMode, Policy};

use super::Activity;
use crate::policy_sources::transaction::document::{Relaxation, Restrictions};

/// Comparison evidence from the latest durable policy and a separately known Project cap.
#[derive(Clone, Copy)]
pub(crate) struct Current<'a> {
    pub(crate) policy: &'a Policy,
    /// Unknown at historical resume; neither mode nor lowering history encodes this cap.
    pub(crate) max_mode: Option<PermissionMode>,
}

/// One restriction comparison; source bytes and policy candidates never enter a prompt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Change {
    pub(crate) loss: Relaxation,
    pub(crate) target: Restrictions,
}

/// Current-policy losses retain the source union separately from the held effective union.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CurrentChange {
    pub(crate) restrictions: Change,
    pub(crate) removed: SecretExclusions,
    pub(crate) target: SecretExclusions,
}

impl CurrentChange {
    pub(super) fn new(
        current: Option<Current<'_>>,
        source: &Policy,
        max_mode: PermissionMode,
        exclusions: SecretExclusions,
    ) -> Self {
        let target = Restrictions {
            deny: source.deny_rules.clone(),
            protected_paths: source.protected_paths.clone(),
            max_mode,
        };
        let previous = current.map_or_else(
            || target.clone(),
            |current| Restrictions {
                deny: current.policy.deny_rules.clone(),
                protected_paths: current.policy.protected_paths.clone(),
                max_mode: current.max_mode.unwrap_or(max_mode),
            },
        );
        let held = current.and_then(|current| current.policy.secret_exclusions.as_ref());
        Self {
            restrictions: Change {
                loss: Relaxation::between(&previous, &target),
                target,
            },
            removed: held.map_or_else(SecretExclusions::default, |held| {
                held.difference(&exclusions)
            }),
            target: exclusions,
        }
    }
}

/// An accepted removal grants no access until a matching safe-boundary load succeeds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Deferred {
    target: SecretExclusions,
    removed: SecretExclusions,
}

impl Deferred {
    pub(super) fn matches(&self, change: &CurrentChange) -> bool {
        self.target == change.target && self.removed == change.removed
    }
}

/// One displayed request with independent live-policy and Project-baseline comparisons.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Question {
    pub(crate) current: CurrentChange,
    pub(crate) project: Change,
    /// These exclusion removals were already accepted and still await the boundary.
    pub(crate) exclusions_acknowledged: bool,
    pub(crate) activity: Activity,
}

impl Question {
    pub(super) fn required(&self) -> bool {
        !self.current.restrictions.loss.is_empty()
            || !self.project.loss.is_empty()
            || (!self.current.removed.as_slice().is_empty() && !self.exclusions_acknowledged)
    }

    pub(super) fn deferred(&self) -> Option<Deferred> {
        (self.activity == Activity::Active && !self.current.removed.as_slice().is_empty()).then(
            || Deferred {
                target: self.current.target.clone(),
                removed: self.current.removed.clone(),
            },
        )
    }
}
