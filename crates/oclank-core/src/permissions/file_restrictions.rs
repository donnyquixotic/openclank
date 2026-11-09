//! The restrictions an edit's spellings are checked against: a credential
//! in a derived spelling, the fixed secret-name families, the policy's
//! configured exclusions and its protected paths. Pure, so the engine can
//! check every spelling preparation classified against the latest policy
//! again, after preparation and under the worktree lock.

use std::str::FromStr;

use super::{
    ProtectedLocation, ProtectedPattern, matches_builtin_secret_component,
    matches_builtin_secret_pair,
};
use crate::record::{Policy, PolicyDenial};
use crate::redact::Redactor;

/// A path spelling a file tool classified: its normal components relative
/// to the worktree, none empty, `.`, `..` or holding a slash or a NUL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spelling(Vec<Vec<u8>>);

impl Spelling {
    /// The spelling of `components`, or `None` when one is not normal.
    #[must_use]
    pub fn new(components: Vec<Vec<u8>>) -> Option<Self> {
        components
            .iter()
            .all(|name| {
                !matches!(name.as_slice(), b"" | b"." | b"..")
                    && !name.contains(&b'/')
                    && !name.contains(&0)
            })
            .then_some(Self(components))
    }

    /// The components, outermost first.
    #[must_use]
    pub fn components(&self) -> &[Vec<u8>] {
        &self.0
    }

    /// The spelling as the bytes of its slash-joined components.
    fn joined(&self) -> Vec<u8> {
        self.0.join(&b'/')
    }
}

/// The first restriction `spelling` reaches under `policy`: a credential
/// first, as for any derived value, then a secret exclusion, then a
/// protected path. A protected pattern that does not parse protects
/// everything, since the record holds what its source validated.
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
    let components: Vec<&[u8]> = spelling.0.iter().map(Vec::as_slice).collect();
    let protected = policy.protected_paths.iter().any(|text| {
        ProtectedPattern::from_str(text)
            .and_then(|pattern| pattern.classify(&components))
            .map_or(true, |location| location == ProtectedLocation::Protected)
    });
    protected.then_some(PolicyDenial::ProtectedPath)
}

fn is_secret(policy: &Policy, spelling: &Spelling) -> bool {
    let names = &spelling.0;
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
