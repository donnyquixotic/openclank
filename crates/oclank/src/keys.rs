//! Endpoint keys: read from the OS keychain, from a private file beside the
//! configuration, or from an environment variable the configuration names.
//! Every key is checked when it is read, so that the redactor can hold it
//! and a header can carry it, and no message or `Debug` output ever
//! contains it.

#[cfg(test)]
pub(crate) mod fake;
mod file;
mod keychain;

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use oclank_core::provider::EndpointId;
use oclank_core::redact::{MAX_KNOWN_VALUE_BYTES, MIN_KNOWN_VALUE_BYTES, RedactError, Redactor};
use oclank_providers::openai::Credential;

use crate::config::KeySource;

pub(crate) use keychain::{Keychain, KeychainError, os_keychain};

/// The directory of private key files, in the configuration directory.
const KEYS_DIR: &str = "keys";

/// An endpoint's key, checked, and never shown.
pub(crate) struct Key(String);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key([withheld])")
    }
}

impl Key {
    /// The key `text` holds, without trailing whitespace or a line ending.
    ///
    /// # Errors
    ///
    /// Returns [`Refused`] when what remains is too short for the redactor
    /// to hold, longer than it can, or has a space or a control character,
    /// which no header can carry.
    pub(crate) fn new(mut text: String) -> Result<Self, Refused> {
        text.truncate(text.trim_end_matches([' ', '\t', '\r', '\n']).len());
        let problem = if text.is_empty() {
            KeyProblem::Empty
        } else if text.len() < MIN_KNOWN_VALUE_BYTES {
            KeyProblem::TooShort
        } else if text.len() > MAX_KNOWN_VALUE_BYTES {
            KeyProblem::TooLong
        } else if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
            KeyProblem::Malformed
        } else {
            return Ok(Self(text));
        };
        Err(Refused {
            problem,
            value: Rejected(text),
        })
    }

    /// Adds the key to `redactor`, which then withholds it wherever it
    /// appears.
    ///
    /// # Errors
    ///
    /// None for a checked key; the redactor's bounds are the key's.
    pub(crate) fn register(&self, redactor: &mut Redactor) -> Result<(), RedactError> {
        redactor.add_known_value(&self.0)
    }

    /// The key as the adapter sends it, once it is registered.
    pub(crate) fn into_credential(self) -> Credential {
        Credential::new(self.0)
    }
}

/// A value refused as a key, and why.
#[derive(Debug)]
pub(crate) struct Refused {
    pub(crate) problem: KeyProblem,
    pub(crate) value: Rejected,
}

/// A value read where a key belongs and refused as one, kept only so that
/// it can be withheld from what is shown afterwards, and never shown.
pub(crate) struct Rejected(String);

impl fmt::Debug for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Rejected([withheld])")
    }
}

impl Rejected {
    /// Adds the value to `redactor`, which then withholds it wherever it
    /// appears.
    ///
    /// # Errors
    ///
    /// Returns [`RedactError`] for a value shorter or longer than the
    /// redactor can hold: one so short would rewrite ordinary text, so it
    /// cannot be withheld.
    pub(crate) fn withhold(&self, redactor: &mut Redactor) -> Result<(), RedactError> {
        redactor.add_known_value(&self.0)
    }
}

/// What is wrong with a key's text. No variant carries any of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum KeyProblem {
    #[error("it is empty")]
    Empty,
    #[error("it is not text")]
    NotText,
    #[error(
        "it is shorter than {MIN_KNOWN_VALUE_BYTES} bytes, too short to be withheld if it leaked"
    )]
    TooShort,
    #[error("it is longer than {MAX_KNOWN_VALUE_BYTES} bytes")]
    TooLong,
    #[error("it has a space or a control character")]
    Malformed,
}

/// Where a key is kept, for messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Keychain,
    File(PathBuf),
    Variable(String),
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Keychain => f.write_str("the keychain"),
            Self::File(path) => write!(f, "{}", path.display()),
            Self::Variable(name) => write!(f, "${name}"),
        }
    }
}

/// Why a key cannot be read or saved. Every message names the endpoint and
/// the place, never the key.
#[derive(Debug, thiserror::Error)]
pub(crate) enum KeyError {
    #[error("endpoint `{}` has no key in {place}", endpoint.0)]
    Missing { endpoint: EndpointId, place: Place },
    #[error("endpoint `{}`: the key in {place} cannot be used: {problem}", endpoint.0)]
    Unusable {
        endpoint: EndpointId,
        place: Place,
        problem: KeyProblem,
        /// `None` for a value that is not text.
        value: Option<Rejected>,
    },
    #[error("endpoint `{}`: the keychain: {source}", endpoint.0)]
    Keychain {
        endpoint: EndpointId,
        source: KeychainError,
    },
    #[error("endpoint `{}`: {}: {source}", endpoint.0, path.display())]
    File {
        endpoint: EndpointId,
        path: PathBuf,
        source: file::FileError,
    },
}

/// The keychain, the private key files, and the environment.
pub(crate) struct KeyStore<'a> {
    keychain: &'a dyn Keychain,
    /// The configuration directory, whose `keys` directory holds the files.
    dir: PathBuf,
    variable: &'a dyn Fn(&str) -> Option<OsString>,
}

impl<'a> KeyStore<'a> {
    /// A store over `keychain`, with private files under `dir` and
    /// variables looked up with `variable`.
    pub(crate) fn new(
        keychain: &'a dyn Keychain,
        dir: &Path,
        variable: &'a dyn Fn(&str) -> Option<OsString>,
    ) -> Self {
        Self {
            keychain,
            dir: dir.to_owned(),
            variable,
        }
    }

    /// The private file that holds `endpoint`'s key.
    pub(crate) fn file(&self, endpoint: &EndpointId) -> PathBuf {
        self.dir.join(KEYS_DIR).join(&endpoint.0)
    }

    /// Where `source` keeps `endpoint`'s key.
    pub(crate) fn place(&self, endpoint: &EndpointId, source: &KeySource) -> Place {
        match source {
            KeySource::Keychain => Place::Keychain,
            KeySource::File => Place::File(self.file(endpoint)),
            KeySource::Env(name) => Place::Variable(name.clone()),
        }
    }

    /// `endpoint`'s key, from where `source` says it is kept.
    ///
    /// # Errors
    ///
    /// Returns [`KeyError`] when the key is missing, cannot be read, or
    /// cannot be used.
    pub(crate) fn read(&self, endpoint: &EndpointId, source: &KeySource) -> Result<Key, KeyError> {
        let place = self.place(endpoint, source);
        let unusable = |problem, value| KeyError::Unusable {
            endpoint: endpoint.clone(),
            place: place.clone(),
            problem,
            value,
        };
        let text = match source {
            KeySource::Keychain => {
                self.keychain
                    .read(&endpoint.0)
                    .map_err(|source| KeyError::Keychain {
                        endpoint: endpoint.clone(),
                        source,
                    })?
            }
            KeySource::File => {
                let path = self.file(endpoint);
                file::read(&path)
                    .map_err(|source| KeyError::File {
                        endpoint: endpoint.clone(),
                        path,
                        source,
                    })?
                    .map(String::from_utf8)
                    .transpose()
                    .map_err(|_| unusable(KeyProblem::NotText, None))?
            }
            KeySource::Env(name) => (self.variable)(name)
                .map(OsString::into_string)
                .transpose()
                .map_err(|_| unusable(KeyProblem::NotText, None))?,
        };
        let text = text.ok_or_else(|| KeyError::Missing {
            endpoint: endpoint.clone(),
            place: place.clone(),
        })?;
        Key::new(text).map_err(|refused| unusable(refused.problem, Some(refused.value)))
    }
}

#[cfg(test)]
mod tests;
