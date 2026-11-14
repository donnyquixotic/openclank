//! Complete projections preserve source order and inactive rules after one-time literal classification.

use serde_json::Value;

use super::{
    ScreenedSource, SourceCommandError, SourceField, SourceFields, SourceKind,
    SourceProtectionError,
};
use crate::permissions::{CommandSelector, LiteralCommandSelector, SecretExclusions};
use crate::record::{JsonObject, PermissionMode, Rule};
use crate::redact::Redactor;

/// The native classifier's result, without any retained object or permission to execute.
pub enum LiteralProjection {
    /// Canonical text from a present, regular executable.
    Present(String),
    /// Positive ordinary absence preserves the supplied spelling as an inactive rule.
    Absent,
}

/// A zero-based position in one original source rule list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuleLocation {
    pub field: SourceField,
    pub index: usize,
}

/// Validated source values, with inactive positions kept outside their recorded rule objects.
pub struct ProjectedSource {
    pub kind: SourceKind,
    pub rules: Vec<Rule>,
    pub deny: Vec<Rule>,
    pub protected_paths: Vec<String>,
    pub max_mode: PermissionMode,
    pub secret_exclusions: Option<SecretExclusions>,
    /// Untrusted warning keys; screen and bound each complete warning before display.
    pub ignored_project_keys: Vec<String>,
    pub inactive: Vec<RuleLocation>,
}

/// Projection failures retain only fixed locations and the classifier's typed error.
#[derive(Debug, thiserror::Error)]
pub enum SourceProjectionError<E> {
    #[error(transparent)]
    Commands(#[from] SourceCommandError),
    #[error(transparent)]
    Protection(#[from] SourceProtectionError),
    #[error("{kind:?} source {location:?}: literal classification failed: {source}")]
    Literal {
        kind: SourceKind,
        location: RuleLocation,
        #[source]
        source: E,
    },
    #[error("{kind:?} source {location:?}: invalid canonical selector")]
    InvalidProjection {
        kind: SourceKind,
        location: RuleLocation,
    },
    #[error("{kind:?} source {location:?}: canonical selector carries a credential")]
    Credential {
        kind: SourceKind,
        location: RuleLocation,
    },
}

impl ScreenedSource {
    /// Validates the whole command/protected grammar, then classifies every literal once.
    ///
    /// The classifier checks native kind, execute access, absence and worktree containment.
    /// Returned canonical text is grammar-checked and credential-screened before projection.
    /// No policy, filesystem proof, acknowledgement or durable effect is produced here.
    ///
    /// # Errors
    ///
    /// Refuses the complete source on grammar, protected-path, classification or projection failure.
    pub fn project_literals<E>(
        self,
        redactor: &Redactor,
        mut classify: impl FnMut(
            LiteralCommandSelector<'_>,
            SourceField,
        ) -> Result<LiteralProjection, E>,
    ) -> Result<ProjectedSource, SourceProjectionError<E>> {
        self.validate_command_rules()?;
        self.compile_protected_paths()?;
        let kind = self.decoded().kind();
        let (fields, ignored_project_keys, secret_exclusions) = self.into_parts();
        let (allows, denies, protected_paths, max_mode) = match fields {
            SourceFields::User(fields) => (
                fields.rules,
                fields.deny,
                fields.protected_paths,
                PermissionMode::FullAuto,
            ),
            SourceFields::Restrictions(fields) => (
                Vec::new(),
                fields.deny,
                fields.protected_paths,
                fields.max_mode,
            ),
        };
        let mut inactive = Vec::new();
        let mut project = |fields, field, index| {
            project_rule(
                fields,
                kind,
                RuleLocation { field, index },
                redactor,
                &mut classify,
                &mut inactive,
            )
        };
        let rules = allows
            .into_iter()
            .enumerate()
            .map(|(index, rule)| project(rule.into_fields(), SourceField::Rule, index))
            .collect::<Result<_, _>>()?;
        let deny = denies
            .into_iter()
            .enumerate()
            .map(|(index, rule)| project(rule.into_fields(), SourceField::Deny, index))
            .collect::<Result<_, _>>()?;
        Ok(ProjectedSource {
            kind,
            rules,
            deny,
            protected_paths,
            max_mode,
            secret_exclusions,
            ignored_project_keys,
            inactive,
        })
    }
}

fn project_rule<E>(
    mut fields: JsonObject,
    kind: SourceKind,
    location: RuleLocation,
    redactor: &Redactor,
    classify: &mut impl FnMut(LiteralCommandSelector<'_>, SourceField) -> Result<LiteralProjection, E>,
    inactive: &mut Vec<RuleLocation>,
) -> Result<Rule, SourceProjectionError<E>> {
    let invalid = || SourceProjectionError::InvalidProjection { kind, location };
    let supplied = fields
        .get("executable")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?;
    if let CommandSelector::Literal(literal) =
        CommandSelector::compile(supplied).map_err(|_| invalid())?
    {
        match classify(literal.borrowed(), location.field).map_err(|source| {
            SourceProjectionError::Literal {
                kind,
                location,
                source,
            }
        })? {
            LiteralProjection::Absent => inactive.push(location),
            LiteralProjection::Present(canonical) => {
                LiteralCommandSelector::compile(&canonical).map_err(|_| invalid())?;
                if redactor.finds_credential(&canonical) {
                    return Err(SourceProjectionError::Credential { kind, location });
                }
                fields.insert("executable".to_owned(), Value::String(canonical));
            }
        }
    }
    Ok(Rule(fields))
}

#[cfg(test)]
mod tests;
