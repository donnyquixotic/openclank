//! Field decoding rejects mistyped TOML without normalizing text or activating a policy.

use super::decoded::{
    RestrictionSourceFields, SourceFields, SourceFieldsError, SourceFieldsProblem, UserSourceFields,
};
use super::{SourceEnvelope, SourceField, SourceKind};
use crate::permissions::{ParsedAllowRule, ParsedDenyRule, RuleSchemaError};
use crate::record::{JsonObject, PermissionMode};
use serde_json::Value as Json;
use toml::{Table, Value};

/// Complete structurally decoded source data, without credential or native validation.
pub struct DecodedSource {
    kind: SourceKind,
    fields: SourceFields,
    ignored_project_keys: Vec<String>,
}

impl DecodedSource {
    /// Wraps one structurally checked JSON grant for the remaining source validation stages.
    ///
    /// This does not apply TOML input limits to a JSON proposal. Credential, grammar, native
    /// classification and policy-budget checks still precede storage or activation.
    #[must_use]
    pub fn proposed_rule(rule: ParsedAllowRule) -> Self {
        Self {
            kind: SourceKind::Repository,
            fields: SourceFields::User(UserSourceFields {
                rules: vec![rule],
                deny: Vec::new(),
                protected_paths: Vec::new(),
                secret_exclusions: Vec::new(),
            }),
            ignored_project_keys: Vec::new(),
        }
    }

    pub(super) fn into_parts(self) -> (SourceFields, Vec<String>) {
        (self.fields, self.ignored_project_keys)
    }

    /// Reports the original source family for the next validation stage.
    #[must_use]
    pub const fn kind(&self) -> SourceKind {
        self.kind
    }

    /// Borrows structural fields; selectors, exclusions and protected paths remain unvalidated.
    #[must_use]
    pub const fn fields(&self) -> &SourceFields {
        &self.fields
    }

    /// Borrows untrusted Project keys for the same screened, bounded warnings as the envelope.
    #[must_use]
    pub fn ignored_project_keys(&self) -> &[String] {
        &self.ignored_project_keys
    }
}

impl SourceEnvelope {
    /// Checks every recognized field, materializing the exact structural source defaults.
    ///
    /// This does not resolve paths, screen credentials, canonicalize exclusions, enforce policy
    /// bounds, acknowledge removals or make sources durable. No partial result escapes failure.
    ///
    /// # Errors
    ///
    /// Returns a known source/field/index and safe typed cause, never input values or snippets.
    pub fn decode(self) -> Result<DecodedSource, SourceFieldsError> {
        let Self {
            kind,
            mut fields,
            ignored_project_keys,
        } = self;
        let deny = rules(
            &mut fields,
            kind,
            "deny",
            SourceField::Deny,
            ParsedDenyRule::decode,
        )?;
        let protected_paths = texts(
            &mut fields,
            kind,
            "protected_paths",
            SourceField::ProtectedPaths,
        )?;
        let fields = match kind {
            SourceKind::Global | SourceKind::Repository => SourceFields::User(UserSourceFields {
                rules: rules(
                    &mut fields,
                    kind,
                    "rule",
                    SourceField::Rule,
                    ParsedAllowRule::decode,
                )?,
                deny,
                protected_paths,
                secret_exclusions: texts(
                    &mut fields,
                    kind,
                    "secret_exclusions",
                    SourceField::SecretExclusions,
                )?,
            }),
            SourceKind::Baseline | SourceKind::Project => {
                SourceFields::Restrictions(RestrictionSourceFields {
                    deny,
                    protected_paths,
                    max_mode: mode(fields.remove("max_mode"), kind)?,
                })
            }
        };
        Ok(DecodedSource {
            kind,
            fields,
            ignored_project_keys,
        })
    }
}

const fn error(
    kind: SourceKind,
    field: SourceField,
    index: Option<usize>,
    problem: SourceFieldsProblem,
) -> SourceFieldsError {
    SourceFieldsError {
        kind,
        field,
        index,
        problem,
        rule: None,
    }
}

fn array(
    fields: &mut Table,
    key: &str,
    kind: SourceKind,
    field: SourceField,
) -> Result<Vec<Value>, SourceFieldsError> {
    match fields.remove(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(values)) => Ok(values),
        Some(_) => Err(error(kind, field, None, SourceFieldsProblem::Type)),
    }
}

fn rules<T>(
    fields: &mut Table,
    kind: SourceKind,
    key: &str,
    field: SourceField,
    decode: impl Fn(JsonObject) -> Result<T, RuleSchemaError>,
) -> Result<Vec<T>, SourceFieldsError> {
    array(fields, key, kind, field)?
        .into_iter()
        .enumerate()
        .map(|(index, value)| {
            let Json::Object(object) = json_shape(value, 0) else {
                return Err(error(kind, field, Some(index), SourceFieldsProblem::Type));
            };
            decode(object).map_err(|rule| SourceFieldsError {
                rule: Some(rule),
                ..error(kind, field, Some(index), SourceFieldsProblem::Rule)
            })
        })
        .collect()
}

fn texts(
    fields: &mut Table,
    kind: SourceKind,
    key: &str,
    field: SourceField,
) -> Result<Vec<String>, SourceFieldsError> {
    array(fields, key, kind, field)?
        .into_iter()
        .enumerate()
        .map(|(index, value)| {
            let Value::String(text) = value else {
                return Err(error(kind, field, Some(index), SourceFieldsProblem::Type));
            };
            if text.is_empty() || text.len() > 4096 || text.chars().any(char::is_control) {
                return Err(error(kind, field, Some(index), SourceFieldsProblem::Text));
            }
            Ok(text)
        })
        .collect()
}

fn mode(value: Option<Value>, kind: SourceKind) -> Result<PermissionMode, SourceFieldsError> {
    let Some(value) = value else {
        return Ok(PermissionMode::FullAuto);
    };
    let Value::String(value) = value else {
        return Err(error(
            kind,
            SourceField::MaxMode,
            None,
            SourceFieldsProblem::Type,
        ));
    };
    match value.as_str() {
        "read-only" => Ok(PermissionMode::ReadOnly),
        "ask" => Ok(PermissionMode::Ask),
        "auto-edit" => Ok(PermissionMode::AutoEdit),
        "full-auto" => Ok(PermissionMode::FullAuto),
        _ => Err(error(
            kind,
            SourceField::MaxMode,
            None,
            SourceFieldsProblem::Range,
        )),
    }
}

fn json_shape(value: Value, depth: u8) -> Json {
    // The schema has at most three nested levels; null preserves a rejection of unsupported shapes.
    if depth > 3 {
        return Json::Null;
    }
    match value {
        Value::String(value) => Json::String(value),
        Value::Integer(value) => Json::Number(value.into()),
        Value::Boolean(value) => Json::Bool(value),
        Value::Float(value) => serde_json::Number::from_f64(value).map_or(Json::Null, Json::Number),
        Value::Datetime(_) => Json::Null,
        Value::Array(values) => Json::Array(
            values
                .into_iter()
                .map(|value| json_shape(value, depth + 1))
                .collect(),
        ),
        Value::Table(values) => Json::Object(
            values
                .into_iter()
                .map(|(key, value)| (key, json_shape(value, depth + 1)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests;
