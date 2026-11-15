//! Command screening checks all complete values before exclusions in either current policy.

use super::Spelling;
use super::file_restrictions::is_secret;
use crate::record::Policy;
use crate::redact::Redactor;

/// One qualified lexical or resolved path spelling, supplied independently of the other.
#[derive(Clone, Copy, Debug)]
pub struct CommandSpelling<'a> {
    /// Selects W-relative restriction coordinates independently for this one observation.
    pub in_worktree: bool,
    /// W-relative inside W, absolute outside W; the entry role is ignored.
    pub restriction_spelling: &'a Spelling,
    /// Complete absolute normal components with an implicit root marker.
    pub absolute_spelling: &'a Spelling,
}

/// The two global command-screen denials, mapped to existing durable reasons by the caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandScreenDenial {
    /// A complete original or derived value contains a credential.
    Credential,
    /// A qualified spelling names an exclusion or lies in the data directory.
    SecretExclusion,
}

/// Screens complete values before checking qualified paths against either policy and the data roots.
///
/// `values` contains every original argument and complete derived native byte spelling.
/// Each path pair belongs to this invocation and its working directory; lexical and resolved
/// spellings are separate entries. `data_roots` contains recorded and canonical absolute
/// data-directory components. Root markers are implicit; empty components mean filesystem
/// root, never missing preparation. Spelling roles have no effect. `None` grants no permission.
#[must_use]
pub fn command_screen(
    redactor: &Redactor,
    snapshot: &Policy,
    live: &Policy,
    values: &[&[u8]],
    spellings: &[CommandSpelling<'_>],
    data_roots: [&Spelling; 2],
) -> Option<CommandScreenDenial> {
    if values
        .iter()
        .any(|value| redactor.finds_credential_bytes(value))
    {
        return Some(CommandScreenDenial::Credential);
    }
    spellings
        .iter()
        .any(|spelling| {
            is_secret(snapshot, spelling.restriction_spelling)
                || is_secret(live, spelling.restriction_spelling)
                || data_roots.iter().any(|root| {
                    spelling
                        .absolute_spelling
                        .components()
                        .starts_with(root.components())
                })
        })
        .then_some(CommandScreenDenial::SecretExclusion)
}

#[cfg(test)]
pub(super) mod tests;
