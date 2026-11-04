//! Current source entries are screened before canonical deduplication can hide one.

use super::SecretExclusions;
use crate::permissions::{SecretPattern, SecretPatternError};
use crate::redact::Redactor;

/// Why current user exclusions were refused, without retaining their text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SecretExclusionSourceError {
    /// Supplied or normalized spelling carries a credential; the whole source is refused.
    #[error("secret exclusion at index {index} carries a credential")]
    Credential {
        /// From zero, before sorting or deduplication.
        index: usize,
    },
    /// Malformed entries are refused rather than corrected or omitted.
    #[error("secret exclusion at index {index}: {source}")]
    Invalid {
        /// From zero, before sorting or deduplication.
        index: usize,
        /// Contains only the typed grammar rejection, never the supplied text.
        #[source]
        source: SecretPatternError,
    },
}

impl SecretExclusions {
    /// Validates each current user-source entry as supplied and after normalization,
    /// then sorts and deduplicates the complete set. Failure returns no partial set.
    /// Historical records decode separately without checking current credentials.
    ///
    /// # Errors
    ///
    /// Returns [`SecretExclusionSourceError`] with the original entry index and no
    /// entry text when grammar or credential screening fails.
    pub fn from_source<'a>(
        entries: impl IntoIterator<Item = &'a str>,
        redactor: &Redactor,
    ) -> Result<Self, SecretExclusionSourceError> {
        let mut patterns = Vec::new();
        for (index, text) in entries.into_iter().enumerate() {
            if redactor.finds_credential(text) {
                return Err(SecretExclusionSourceError::Credential { index });
            }
            let pattern: SecretPattern = text
                .parse()
                .map_err(|source| SecretExclusionSourceError::Invalid { index, source })?;
            if redactor.finds_credential(pattern.as_str()) {
                return Err(SecretExclusionSourceError::Credential { index });
            }
            patterns.push(pattern);
        }
        Ok(Self::new(patterns))
    }
}
