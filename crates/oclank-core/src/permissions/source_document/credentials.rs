//! Current executable text is refused on credential matches before exclusion canonicalization.

use super::{DecodedSource, SourceField, SourceFields, SourceKind};
use crate::permissions::{
    ParsedAllowRule, ParsedDenyRule, SecretExclusionSourceError, SecretExclusions,
};
use crate::record::JsonObject;
use crate::redact::Redactor;
use serde_json::Value;

/// Why current source text cannot proceed to native semantic validation.
#[expect(
    missing_docs,
    reason = "Known source, field and array-index locations describe plain data"
)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SourceScreenError {
    #[error("{kind:?} source {field:?} item {index} carries a credential")]
    Credential {
        kind: SourceKind,
        field: SourceField,
        index: usize,
    },
    #[error("{kind:?} source exclusions: {source}")]
    Exclusions {
        kind: SourceKind,
        #[source]
        source: SecretExclusionSourceError,
    },
}

/// Supplied source text screened against one credential set, with canonical user exclusions.
///
/// This is not authority: native selectors and other normalized projections still require
/// credential checks, semantic validation, policy bounds and acknowledgements before activation.
pub struct ScreenedSource {
    decoded: DecodedSource,
    user_exclusions: Option<SecretExclusions>,
}

impl ScreenedSource {
    pub(super) fn into_parts(self) -> (SourceFields, Vec<String>, Option<SecretExclusions>) {
        let (fields, ignored) = self.decoded.into_parts();
        (fields, ignored, self.user_exclusions)
    }

    /// Borrows the unchanged supplied data, including original strings, order and duplicates.
    #[must_use]
    pub const fn decoded(&self) -> &DecodedSource {
        &self.decoded
    }

    /// Borrows canonical user additions; Project and Baseline supply none.
    #[must_use]
    pub const fn user_exclusions(&self) -> Option<&SecretExclusions> {
        self.user_exclusions.as_ref()
    }
}

impl DecodedSource {
    /// Refuses credentials in every rule string and protected path before canonical exclusions.
    ///
    /// User exclusions use their supplied-and-normalized checks before sorting/deduplication.
    /// Ignored Project keys/values are not executable text; warning presentation remains screened
    /// separately. No text is rewritten, no rule omitted and no partial result returned.
    ///
    /// # Errors
    ///
    /// Returns safe source/field/index or exclusion causes without the supplied credential text.
    pub fn screen_credentials(
        self,
        redactor: &Redactor,
    ) -> Result<ScreenedSource, SourceScreenError> {
        let kind = self.kind();
        let user_exclusions = match self.fields() {
            SourceFields::User(fields) => {
                screen_rules(
                    fields.rules.iter().map(ParsedAllowRule::fields),
                    kind,
                    SourceField::Rule,
                    redactor,
                )?;
                screen_rules(
                    fields.deny.iter().map(ParsedDenyRule::fields),
                    kind,
                    SourceField::Deny,
                    redactor,
                )?;
                screen_texts(
                    &fields.protected_paths,
                    kind,
                    SourceField::ProtectedPaths,
                    redactor,
                )?;
                Some(
                    SecretExclusions::from_source(
                        fields.secret_exclusions.iter().map(String::as_str),
                        redactor,
                    )
                    .map_err(|source| SourceScreenError::Exclusions { kind, source })?,
                )
            }
            SourceFields::Restrictions(fields) => {
                screen_rules(
                    fields.deny.iter().map(ParsedDenyRule::fields),
                    kind,
                    SourceField::Deny,
                    redactor,
                )?;
                screen_texts(
                    &fields.protected_paths,
                    kind,
                    SourceField::ProtectedPaths,
                    redactor,
                )?;
                None
            }
        };
        Ok(ScreenedSource {
            decoded: self,
            user_exclusions,
        })
    }
}

fn screen_rules<'a>(
    rules: impl IntoIterator<Item = &'a JsonObject>,
    kind: SourceKind,
    field: SourceField,
    redactor: &Redactor,
) -> Result<(), SourceScreenError> {
    for (index, rule) in rules.into_iter().enumerate() {
        if rule
            .values()
            .any(|value| carries_credential(value, redactor))
        {
            return Err(SourceScreenError::Credential { kind, field, index });
        }
    }
    Ok(())
}

fn screen_texts(
    texts: &[String],
    kind: SourceKind,
    field: SourceField,
    redactor: &Redactor,
) -> Result<(), SourceScreenError> {
    for (index, text) in texts.iter().enumerate() {
        if redactor.finds_credential(text) {
            return Err(SourceScreenError::Credential { kind, field, index });
        }
    }
    Ok(())
}

fn carries_credential(value: &Value, redactor: &Redactor) -> bool {
    match value {
        Value::String(text) => redactor.finds_credential(text),
        Value::Array(values) => values
            .iter()
            .any(|value| carries_credential(value, redactor)),
        Value::Object(values) => values
            .values()
            .any(|value| carries_credential(value, redactor)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

#[cfg(test)]
mod tests;
