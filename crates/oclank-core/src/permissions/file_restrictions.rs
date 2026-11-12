//! The restrictions an edit's spellings are checked against: a credential
//! in a derived spelling, the fixed secret-name families, the policy's
//! configured exclusions and its protected paths. Pure, so the engine can
//! check every spelling preparation classified against the latest policy
//! again, after preparation and under the worktree lock.

use std::str::FromStr;
use std::sync::Arc;

use super::{
    ProtectedLocation, ProtectedPattern, matches_builtin_secret_component,
    matches_builtin_secret_pair,
};
use crate::record::{Policy, PolicyDenial};
use crate::redact::Redactor;

/// What a change does to the entry a spelling names, which decides whether
/// a location a protected pattern reserves may be touched (D59).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpellingRole {
    /// An existing directory the change passes through.
    Traversed,
    /// A name that does not exist yet and the change creates.
    Created,
    /// An existing entry the change replaces or whose identity it changes;
    /// a reserved location refuses it.
    Replaced,
}

/// Validated normal path components in the caller's coordinate system, with an entry role.
/// Components are nonempty, different from `.`/`..`, and contain neither slash nor NUL.
/// An empty sequence represents that coordinate system's root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spelling {
    components: Vec<Vec<u8>>,
    role: SpellingRole,
}

impl Spelling {
    /// The spelling of `components`, or `None` when one is not normal.
    #[must_use]
    pub fn new(components: Vec<Vec<u8>>, role: SpellingRole) -> Option<Self> {
        components
            .iter()
            .all(|name| {
                !matches!(name.as_slice(), b"" | b"." | b"..")
                    && !name.contains(&b'/')
                    && !name.contains(&0)
            })
            .then_some(Self { components, role })
    }

    /// The components, outermost first.
    #[must_use]
    pub fn components(&self) -> &[Vec<u8>] {
        &self.components
    }

    /// What the change does to the entry the spelling names.
    #[must_use]
    pub const fn role(&self) -> SpellingRole {
        self.role
    }

    /// The spelling as the bytes of its slash-joined components.
    fn joined(&self) -> Vec<u8> {
        self.components.join(&b'/')
    }
}

/// The first restriction `spelling` reaches under `policy`: a credential
/// first, as for any derived value, then a secret exclusion, then a
/// protected path, which an entry the change replaces also reaches when a
/// pattern reserves it. A protected pattern that does not parse protects
/// everything, since the record holds what its source validated.
/// File-tool spellings are relative to the worktree.
#[must_use]
pub fn file_denial(
    policy: &Policy,
    redactor: &Redactor,
    spelling: &Spelling,
) -> Option<PolicyDenial> {
    if redactor.finds_credential_bytes(&spelling.joined()) {
        return Some(PolicyDenial::CredentialInArguments);
    }
    if is_secret(policy, spelling) {
        return Some(PolicyDenial::SecretExclusion);
    }
    let components: Vec<&[u8]> = spelling.components.iter().map(Vec::as_slice).collect();
    let protected = policy.protected_paths.iter().any(|text| {
        ProtectedPattern::from_str(text)
            .and_then(|pattern| pattern.classify(&components))
            .map_or(true, |location| match location {
                ProtectedLocation::Protected => true,
                ProtectedLocation::Reserved => spelling.role == SpellingRole::Replaced,
                ProtectedLocation::Unprotected => false,
            })
    });
    protected.then_some(PolicyDenial::ProtectedPath)
}

/// The restrictions as one policy holds them, which preparation checks
/// every spelling against before it opens any content.
#[derive(Clone)]
pub struct FileRestrictions {
    policy: Arc<Policy>,
    redactor: Arc<Redactor>,
}

impl FileRestrictions {
    /// The restrictions `policy` publishes, with credentials `redactor` finds.
    #[must_use]
    pub const fn new(policy: Arc<Policy>, redactor: Arc<Redactor>) -> Self {
        Self { policy, redactor }
    }

    /// The first restriction a W-relative `spelling` reaches, as [`file_denial`] finds it.
    #[must_use]
    pub fn denial(&self, spelling: &Spelling) -> Option<PolicyDenial> {
        file_denial(&self.policy, &self.redactor, spelling)
    }
}

/// Tests fixed families and configured exclusions in the spelling's supplied coordinates.
pub(super) fn is_secret(policy: &Policy, spelling: &Spelling) -> bool {
    let names = &spelling.components;
    names
        .iter()
        .any(|name| matches_builtin_secret_component(name))
        || names
            .windows(2)
            .any(|pair| matches_builtin_secret_pair(&pair[0], &pair[1]))
        || policy.secret_exclusions.as_ref().is_some_and(|exclusions| {
            exclusions
                .as_slice()
                .iter()
                .any(|pattern| pattern.matches_components(names.iter().map(Vec::as_slice)))
        })
}

#[cfg(test)]
mod tests;
