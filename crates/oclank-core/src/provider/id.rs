//! The names of endpoints and models, valid by construction: an endpoint
//! identifier is safe as a file name and a keychain entry on every
//! platform, and a model name is bounded so a `bindings` record that holds
//! one per role stays well under its line bound. Records keep these names as
//! plain strings, since a record written by another build is history; a name
//! from a record becomes one of these only when it is put to use.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize, Serializer};

/// The longest endpoint identifier, in bytes.
pub const MAX_ENDPOINT_ID_BYTES: usize = 32;

/// The longest model name, in bytes: far past any real one.
pub const MAX_MODEL_ID_BYTES: usize = 256;

/// What an endpoint identifier may be, as every message that refuses one
/// says it.
pub const ENDPOINT_ID_RULE: &str =
    "up to 32 lowercase letters, digits and hyphens, starting with a letter";

/// Why a name is not an identifier.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    /// At most [`MAX_ENDPOINT_ID_BYTES`], refused for its characters, and
    /// quoted as given.
    #[error("`{0}` is not an endpoint identifier: use {ENDPOINT_ID_RULE}")]
    Endpoint(String),
    /// Longer than any identifier, so not quoted.
    #[error("an endpoint identifier is {0} bytes: use {ENDPOINT_ID_RULE}")]
    EndpointLength(usize),
    /// Not quoted, since it may be far too long to show.
    #[error("a model name is {0} bytes: use 1 to {MAX_MODEL_ID_BYTES}")]
    Model(usize),
}

/// An endpoint's short lowercase identifier, such as `openrouter` or
/// `local-llama`: up to [`MAX_ENDPOINT_ID_BYTES`] lowercase ASCII letters,
/// digits and hyphens, starting with a letter, and none of the names Windows
/// reserves for devices.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct EndpointId(String);

/// A model's name as its endpoint expects it, slashes and all: 1 to
/// [`MAX_MODEL_ID_BYTES`] bytes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct ModelId(String);

impl EndpointId {
    /// The identifier as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl ModelId {
    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether `id` names an endpoint.
fn is_endpoint_id(id: &str) -> bool {
    id.len() <= MAX_ENDPOINT_ID_BYTES
        && id.starts_with(|first: char| first.is_ascii_lowercase())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !is_device_name(id)
}

/// Whether Windows opens a device for a file named `id`, whatever its
/// directory.
const fn is_device_name(id: &str) -> bool {
    match id.as_bytes() {
        b"con" | b"prn" | b"aux" | b"nul" => true,
        [b'c', b'o', b'm', digit] | [b'l', b'p', b't', digit] => digit.is_ascii_digit(),
        _ => false,
    }
}

impl TryFrom<String> for EndpointId {
    type Error = IdError;

    fn try_from(id: String) -> Result<Self, IdError> {
        if is_endpoint_id(&id) {
            Ok(Self(id))
        } else if id.len() > MAX_ENDPOINT_ID_BYTES {
            Err(IdError::EndpointLength(id.len()))
        } else {
            Err(IdError::Endpoint(id))
        }
    }
}

impl TryFrom<String> for ModelId {
    type Error = IdError;

    fn try_from(name: String) -> Result<Self, IdError> {
        if (1..=MAX_MODEL_ID_BYTES).contains(&name.len()) {
            Ok(Self(name))
        } else {
            Err(IdError::Model(name.len()))
        }
    }
}

impl FromStr for EndpointId {
    type Err = IdError;

    fn from_str(id: &str) -> Result<Self, IdError> {
        id.to_owned().try_into()
    }
}

impl FromStr for ModelId {
    type Err = IdError;

    fn from_str(name: &str) -> Result<Self, IdError> {
        name.to_owned().try_into()
    }
}

impl From<EndpointId> for String {
    fn from(id: EndpointId) -> Self {
        id.0
    }
}

impl From<ModelId> for String {
    fn from(name: ModelId) -> Self {
        name.0
    }
}

impl Serialize for EndpointId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl Serialize for ModelId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl fmt::Display for EndpointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Display for ModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_endpoint_identifier_is_a_short_portable_name() {
        for id in ["openrouter", "local-llama", "a", "a1-", &"a".repeat(32)] {
            assert_eq!(
                id.parse::<EndpointId>().map(String::from).as_deref(),
                Ok(id),
                "{id}"
            );
        }
        for id in [
            "",
            "Open",
            "1st",
            "-a",
            "a_b",
            "a.b",
            "é",
            "con",
            "nul",
            "com1",
            "com0",
            "lpt9",
            "prn",
            "aux",
            "2x",
            "../keys",
            "local/llama",
        ] {
            assert_eq!(
                id.parse::<EndpointId>(),
                Err(IdError::Endpoint(id.to_owned())),
                "{id}"
            );
        }
        let long = "a".repeat(20_000);
        assert_eq!(
            long.parse::<EndpointId>(),
            Err(IdError::EndpointLength(20_000))
        );
        assert!(!IdError::EndpointLength(20_000).to_string().contains("aaaa"));
        assert_eq!(
            "a".repeat(33).parse::<EndpointId>(),
            Err(IdError::EndpointLength(33))
        );
        assert!("com".parse::<EndpointId>().is_ok());
        assert!("com10".parse::<EndpointId>().is_ok());
        assert!(ENDPOINT_ID_RULE.starts_with(&format!("up to {MAX_ENDPOINT_ID_BYTES} ")));
    }

    #[test]
    fn a_model_name_is_one_to_the_bound_in_bytes_kept_as_written() {
        let longest = "é".repeat(MAX_MODEL_ID_BYTES / 2);
        assert_eq!(
            longest.parse::<ModelId>().map(String::from),
            Ok(longest.clone())
        );
        assert!("z-ai/glm-5.3".parse::<ModelId>().is_ok());
        assert_eq!("".parse::<ModelId>(), Err(IdError::Model(0)));
        let over = format!("{longest}a");
        assert_eq!(
            over.parse::<ModelId>(),
            Err(IdError::Model(MAX_MODEL_ID_BYTES + 1))
        );
        assert!(!IdError::Model(300).to_string().contains("aaaa"));
    }

    #[test]
    fn deserializing_checks_as_constructing_does() {
        assert!(serde_json::from_str::<EndpointId>("\"openrouter\"").is_ok());
        assert!(serde_json::from_str::<EndpointId>("\"Open\"").is_err());
        assert!(serde_json::from_str::<ModelId>("\"\"").is_err());
        let id: EndpointId = "local".parse().unwrap();
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"local\"");
    }
}
