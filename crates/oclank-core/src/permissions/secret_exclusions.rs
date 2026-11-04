//! Canonical configured additions retain their exact record spelling and ordering.

mod source;
pub use source::SecretExclusionSourceError;

use std::collections::BTreeSet;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use serde_json::Value;

use super::SecretPattern;

/// Sorted, distinct configured additions; mandatory exclusions remain separate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecretExclusions(Vec<SecretPattern>);

impl SecretExclusions {
    /// Sorts and deduplicates patterns already validated at their source boundary.
    #[must_use]
    pub fn new(patterns: impl IntoIterator<Item = SecretPattern>) -> Self {
        let mut patterns: Vec<_> = patterns.into_iter().collect();
        patterns.sort_unstable();
        patterns.dedup();
        Self(patterns)
    }

    /// Borrows canonical patterns in strict UTF-8 byte order.
    #[must_use]
    pub fn as_slice(&self) -> &[SecretPattern] {
        &self.0
    }

    /// Retains every exact pattern from either already validated set.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        let patterns: BTreeSet<_> = self.0.iter().chain(&other.0).collect();
        Self(patterns.into_iter().cloned().collect())
    }

    /// Returns entries absent from `other`, without inferring glob coverage.
    #[must_use]
    pub fn difference(&self, other: &Self) -> Self {
        Self(
            self.0
                .iter()
                .filter(|pattern| other.0.binary_search(pattern).is_err())
                .cloned()
                .collect(),
        )
    }
}

impl Serialize for SecretExclusions {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(SecretPattern::as_str))
    }
}

impl<'de> Deserialize<'de> for SecretExclusions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Value::Array(items) = Value::deserialize(deserializer)? else {
            return Err(de::Error::custom("secret exclusions must be an array"));
        };
        let mut patterns: Vec<SecretPattern> = Vec::with_capacity(items.len());
        for (index, item) in items.into_iter().enumerate() {
            let Value::String(text) = item else {
                return Err(de::Error::custom(format_args!(
                    "secret exclusion at index {index} must be a string"
                )));
            };
            let pattern: SecretPattern = text.parse().map_err(|error| {
                de::Error::custom(format_args!(
                    "invalid secret exclusion at index {index}: {error}"
                ))
            })?;
            if pattern.as_str() != text {
                return Err(de::Error::custom(format_args!(
                    "secret exclusion at index {index} is not canonical"
                )));
            }
            if patterns.last().is_some_and(|previous| previous >= &pattern) {
                return Err(de::Error::custom(
                    "secret exclusions must be sorted and distinct",
                ));
            }
            patterns.push(pattern);
        }
        Ok(Self(patterns))
    }
}

#[cfg(test)]
mod tests;
