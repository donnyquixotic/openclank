//! Exact, bounded historical tool offerings; names never confer authority.

use crate::provider::{MAX_IDENTITY_BYTES, encoded_len};
use serde::{Deserialize, Deserializer, Serialize};

/// The complete JSON offering array, including punctuation, is at most 64 KiB.
pub const MAX_OFFERED_TOOLS_BYTES: usize = 64 * 1024;

/// The maximum encoded bytes between a tool name's JSON quotes.
pub const MAX_OFFERED_TOOL_NAME_BYTES: usize = MAX_IDENTITY_BYTES;

/// Why an offering cannot be recorded without changing its meaning.
#[expect(missing_docs, reason = "plain error variants: names carry the meaning")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OfferedToolsError {
    #[error("an offered tool name is empty")]
    EmptyName,
    /// Name bounds use the session encoder's escaped UTF-8 representation.
    #[error("an offered tool name exceeds its encoded bound")]
    NameTooLong,
    /// `user_shell` is never offered to a model.
    #[error("user_shell cannot be offered")]
    UserShell,
    /// Names must be distinct and sorted by UTF-8 bytes.
    #[error("offered tool names are not strictly ordered")]
    Order,
    /// Names and all array punctuation count toward the bound.
    #[error("the tool offering exceeds its encoded bound")]
    TooLarge,
}

/// Immutable, distinct tool names in ascending UTF-8 order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct OfferedTools(Vec<String>);

impl OfferedTools {
    /// Validates exact names without sorting, trimming or omitting them.
    ///
    /// # Errors
    ///
    /// Returns [`OfferedToolsError`] for invalid names, order or encoded bounds.
    pub fn new(names: Vec<String>) -> Result<Self, OfferedToolsError> {
        let mut bytes = 2;
        let mut previous: Option<&str> = None;
        for name in &names {
            if name.is_empty() {
                return Err(OfferedToolsError::EmptyName);
            }
            if name.len() > MAX_OFFERED_TOOL_NAME_BYTES {
                return Err(OfferedToolsError::NameTooLong);
            }
            let encoded = encoded_len(name);
            if encoded > MAX_OFFERED_TOOL_NAME_BYTES {
                return Err(OfferedToolsError::NameTooLong);
            }
            if name == "user_shell" {
                return Err(OfferedToolsError::UserShell);
            }
            if previous.is_some_and(|previous| previous >= name.as_str()) {
                return Err(OfferedToolsError::Order);
            }
            bytes += encoded + 2 + usize::from(previous.is_some());
            if bytes > MAX_OFFERED_TOOLS_BYTES {
                return Err(OfferedToolsError::TooLarge);
            }
            previous = Some(name);
        }
        Ok(Self(names))
    }

    /// Borrows the recorded names without granting execution authority.
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

impl<'de> Deserialize<'de> for OfferedTools {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let names = Vec::<String>::deserialize(deserializer)?;
        Self::new(names).map_err(serde::de::Error::custom)
    }
}

pub(super) fn present<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<OfferedTools>, D::Error> {
    OfferedTools::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests;
