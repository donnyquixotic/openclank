//! Policy source loads exchange complete results and exact comparison evidence. Questions retain values without source buffers or locks, and shared user presentations screen raw credentials before formatting.

use std::collections::HashSet;

use serde::Serialize;

use super::{ProjectedSource, SecretExclusions};
use crate::record::{PermissionMode, Policy, Rule};

/// Only a root boundary with no proceeding root/child work permits exclusion removal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Activity {
    SafeBoundary,
    Active,
}

/// A Project or Baseline's complete normalized restriction projection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Restrictions {
    pub deny: Vec<Rule>,
    pub protected_paths: Vec<String>,
    pub max_mode: PermissionMode,
}

impl Restrictions {
    /// Copies validated comparison evidence; missing sources have the empty projection.
    #[must_use]
    pub fn from_source(source: Option<&ProjectedSource>) -> Self {
        source.map_or_else(
            || Self {
                deny: Vec::new(),
                protected_paths: Vec::new(),
                max_mode: PermissionMode::FullAuto,
            },
            |source| Self {
                deny: source.deny.clone(),
                protected_paths: source.protected_paths.clone(),
                max_mode: source.max_mode,
            },
        )
    }
}

/// Exact lost members and cap, independent of duplicate counts and display ordering.
#[derive(Clone, Debug)]
pub struct Relaxation {
    pub deny: Vec<Rule>,
    pub protected_paths: Vec<String>,
    pub max_mode: Option<PermissionMode>,
}

impl Relaxation {
    /// Finds removals by complete equality and a raised cap, without inferring glob coverage.
    #[must_use]
    pub fn between(old: &Restrictions, new: &Restrictions) -> Self {
        let remaining: HashSet<_> = new.deny.iter().map(|rule| &rule.0).collect();
        let mut seen = HashSet::new();
        let deny = old
            .deny
            .iter()
            .filter(|rule| !remaining.contains(&rule.0) && seen.insert(&rule.0))
            .cloned()
            .collect();
        let remaining: HashSet<_> = new.protected_paths.iter().collect();
        let mut seen = HashSet::new();
        let protected_paths = old
            .protected_paths
            .iter()
            .filter(|path| !remaining.contains(path) && seen.insert(*path))
            .cloned()
            .collect();
        Self {
            deny,
            protected_paths,
            max_mode: (rank(new.max_mode) > rank(old.max_mode)).then_some(old.max_mode),
        }
    }
    /// Whether the comparison loses no restriction and raises no cap.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.deny.is_empty() && self.protected_paths.is_empty() && self.max_mode.is_none()
    }
}

impl PartialEq for Relaxation {
    fn eq(&self, other: &Self) -> bool {
        self.max_mode == other.max_mode
            && self.deny.iter().map(|rule| &rule.0).collect::<HashSet<_>>()
                == other
                    .deny
                    .iter()
                    .map(|rule| &rule.0)
                    .collect::<HashSet<_>>()
            && self.protected_paths.iter().collect::<HashSet<_>>()
                == other.protected_paths.iter().collect::<HashSet<_>>()
    }
}
impl Eq for Relaxation {}

/// A transient answer matched to both what was lost and the complete displayed target.
pub struct Acknowledgement {
    loss: Relaxation,
    target: Restrictions,
}

impl Acknowledgement {
    /// Captures the exact comparison answered by the user; never serialized or persisted.
    #[must_use]
    pub const fn new(loss: Relaxation, target: Restrictions) -> Self {
        Self { loss, target }
    }
    /// Matches the lost members and the complete displayed target exactly.
    #[must_use]
    pub fn matches(&self, loss: &Relaxation, target: &Restrictions) -> bool {
        self.loss == *loss && self.target == *target
    }
}

/// Comparison evidence from the latest durable policy and a separately known Project cap.
#[derive(Clone, Copy)]
pub struct Current<'a> {
    pub policy: &'a Policy,
    /// Unknown at historical resume; neither mode nor lowering history encodes this cap.
    pub max_mode: Option<PermissionMode>,
}

/// One restriction comparison; source bytes and policy candidates never enter a prompt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    pub loss: Relaxation,
    pub target: Restrictions,
}

/// Current-policy losses retain the source union separately from the held effective union.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CurrentChange {
    pub restrictions: Change,
    pub removed: SecretExclusions,
    pub target: SecretExclusions,
}

impl CurrentChange {
    /// Compares live restrictions and user exclusions with the complete fresh source target.
    #[must_use]
    pub fn new(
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
        let previous = current.map(|current| Restrictions {
            deny: current.policy.deny_rules.clone(),
            protected_paths: current.policy.protected_paths.clone(),
            max_mode: current.max_mode.unwrap_or(max_mode),
        });
        let held = current.and_then(|current| current.policy.secret_exclusions.as_ref());
        Self {
            restrictions: Change {
                loss: Relaxation::between(previous.as_ref().unwrap_or(&target), &target),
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
pub struct Deferred {
    target: SecretExclusions,
    removed: SecretExclusions,
}

impl Deferred {
    /// Whether the complete target and exact removed set are still the accepted comparison.
    #[must_use]
    pub fn matches(&self, change: &CurrentChange) -> bool {
        self.target == change.target && self.removed == change.removed
    }
}

/// One displayed request with independent live-policy and Project-baseline comparisons.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Question {
    pub current: CurrentChange,
    pub project: Change,
    /// These exclusion removals were already accepted and still await the boundary.
    pub exclusions_acknowledged: bool,
    pub activity: Activity,
}

impl Question {
    /// Whether any current or baseline loss still needs a user answer.
    #[must_use]
    pub fn required(&self) -> bool {
        !self.current.restrictions.loss.is_empty()
            || !self.project.loss.is_empty()
            || (!self.current.removed.as_slice().is_empty() && !self.exclusions_acknowledged)
    }

    /// Retains accepted removal evidence only while root activity prevents installation.
    #[must_use]
    pub fn deferred(&self) -> Option<Deferred> {
        (self.activity == Activity::Active && !self.current.removed.as_slice().is_empty()).then(
            || Deferred {
                target: self.current.target.clone(),
                removed: self.current.removed.clone(),
            },
        )
    }
}

const fn rank(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::ReadOnly => 0,
        PermissionMode::Ask => 1,
        PermissionMode::AutoEdit => 2,
        PermissionMode::FullAuto => 3,
    }
}

#[cfg(test)]
mod tests;

mod attempt;
pub use attempt::{
    Attempt, Diagnostic, GrantRequest, Loaded, PolicySource, Ready, Request, SourceError,
    SourceFuture, StoreFuture,
};

mod presentation;
pub use presentation::{
    diagnostic_display, project_relaxation_display, question_display, screened_notice,
};

/// Whether ordinary reload settings match, ignoring publication provenance.
#[must_use]
pub fn same_policy_settings(previous: &Policy, candidate: &Policy) -> bool {
    let Policy {
        mode,
        lowered_from: _,
        rules,
        deny_rules,
        protected_paths,
        secret_exclusions,
        sandbox,
        no_sandbox_flag,
        source: _,
        from_answer: _,
        declined: _,
    } = previous;
    *mode == candidate.mode
        && *rules == candidate.rules
        && *deny_rules == candidate.deny_rules
        && *protected_paths == candidate.protected_paths
        && *secret_exclusions == candidate.secret_exclusions
        && *sandbox == candidate.sandbox
        && *no_sandbox_flag == candidate.no_sandbox_flag
}
