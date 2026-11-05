//! Envelopes retain known source/field identities and safe parse failures.

/// The four independently observed inputs to current policy assembly.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceKind {
    Global,
    Repository,
    Baseline,
    Project,
}

/// Known root members whose values require the next structural decoding stage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceField {
    Version,
    Rule,
    Deny,
    ProtectedPaths,
    SecretExclusions,
    MaxMode,
}

impl SourceField {
    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::Version => "version",
            Self::Rule => "rule",
            Self::Deny => "deny",
            Self::ProtectedPaths => "protected_paths",
            Self::SecretExclusions => "secret_exclusions",
            Self::MaxMode => "max_mode",
        }
    }
}

/// An envelope failure without retaining input values, arbitrary keys or parser messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceEnvelopeProblem {
    TooLarge,
    Encoding,
    Syntax { offset: Option<usize> },
    Version,
    UnknownField,
    UnsupportedSetting,
}

/// A refused source envelope cannot supply partially decoded authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{kind:?} source envelope: {problem:?}")]
pub struct SourceEnvelopeError {
    pub kind: SourceKind,
    pub problem: SourceEnvelopeProblem,
}
