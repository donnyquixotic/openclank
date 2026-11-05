//! Decoded fields remain structural inputs requiring credentials, native validation and durable activation.

use super::{SourceField, SourceKind};
use crate::permissions::{ParsedAllowRule, ParsedDenyRule, RuleSchemaError};
use crate::record::PermissionMode;

/// Complete structural fields from one trusted user source, without semantic authority.
pub struct UserSourceFields {
    pub rules: Vec<ParsedAllowRule>,
    pub deny: Vec<ParsedDenyRule>,
    pub protected_paths: Vec<String>,
    pub secret_exclusions: Vec<String>,
}

/// Structural project restrictions, used directly or as a baseline comparison input.
pub struct RestrictionSourceFields {
    pub deny: Vec<ParsedDenyRule>,
    pub protected_paths: Vec<String>,
    /// A cap only; the full-auto default never selects a session's mode.
    pub max_mode: PermissionMode,
}

/// Source families cannot supply one another's authority fields.
pub enum SourceFields {
    User(UserSourceFields),
    Restrictions(RestrictionSourceFields),
}

/// A safe field-stage failure with no source value, arbitrary key or parser error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceFieldsProblem {
    Type,
    Text,
    Range,
    Rule,
}

/// A decoded source failure retains only known locations and a safe rule-schema cause.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{kind:?} source field {field:?}: {problem:?}, item {index:?}")]
pub struct SourceFieldsError {
    pub kind: SourceKind,
    pub field: SourceField,
    /// From zero in the original root array; a nested rule has its own index.
    pub index: Option<usize>,
    pub problem: SourceFieldsProblem,
    #[source]
    pub rule: Option<RuleSchemaError>,
}
