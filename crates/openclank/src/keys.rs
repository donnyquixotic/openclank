//! Endpoint keys: read from the OS keychain, from a private file beside the
//! configuration, or from an environment variable the configuration names,
//! and saved to the keychain or, where it cannot take them, to the private
//! file. Every key is checked when it is read or made, so that the redactor
//! can hold it and a header can carry it, and no message or `Debug` output
//! ever contains it.

#[cfg(test)]
pub(crate) mod fake;
pub(crate) mod file;
mod keychain;

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use openclank_core::provider::EndpointId;
use openclank_core::redact::{MARKER, MAX_KEY_BYTES, MIN_KEY_BYTES, RedactError, Redactor};
use openclank_providers::http::Credential;

use crate::config::KeySource;

pub(crate) use keychain::{Keychain, KeychainError, os_keychain};

/// The directory of private key files, in the configuration directory.
pub(crate) const KEYS_DIR: &str = "keys";

/// An endpoint's key, checked, and never shown.
#[derive(Clone)]
pub(crate) struct Key(String);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key([withheld])")
    }
}

/// The whitespace a key's text may end with, as a line read from a file or
/// a prompt does; nothing else is trimmed.
const TRAILING: [char; 4] = [' ', '\t', '\r', '\n'];

/// Whether `byte` may be part of a key: an ASCII letter or digit, or one of
/// the punctuation that token, base64 and hex keys use.
const fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

impl Key {
    /// The key `raw` holds, without trailing whitespace or a line ending.
    ///
    /// # Errors
    ///
    /// Returns the [`KeyProblem`] when what remains is empty, shorter or
    /// longer than the redactor can hold, has a byte outside the key
    /// alphabet, or is part of the redaction marker, which a replacement
    /// could recreate.
    pub(crate) fn new(mut raw: String) -> Result<Self, KeyProblem> {
        let end = raw.trim_end_matches(TRAILING).len();
        let candidate = &raw[..end];
        let problem = if candidate.is_empty() {
            KeyProblem::Empty
        } else if candidate.len() < MIN_KEY_BYTES {
            KeyProblem::TooShort
        } else if candidate.len() > MAX_KEY_BYTES {
            KeyProblem::TooLong
        } else if !candidate.bytes().all(is_key_byte) {
            KeyProblem::Alphabet
        } else if MARKER.contains(candidate) {
            KeyProblem::MarkerCollision
        } else {
            raw.truncate(end);
            return Ok(Self(raw));
        };
        Err(problem)
    }

    /// Adds the key to `redactor`, which then replaces it wherever it
    /// appears.
    ///
    /// # Errors
    ///
    /// None for a checked key; the redactor's bounds are the key's.
    pub(crate) fn register(&self, redactor: &mut Redactor) -> Result<(), RedactError> {
        redactor.add_key(&self.0)
    }

    /// The key as the adapter sends it, once it is registered.
    pub(crate) fn into_credential(self) -> Credential {
        Credential::new(self.0)
    }
}

/// What is wrong with a key's text. No variant carries any of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum KeyProblem {
    #[error("it is empty")]
    Empty,
    #[error("it is not text")]
    NotText,
    #[error("it is shorter than {MIN_KEY_BYTES} bytes")]
    TooShort,
    #[error("it is longer than {MAX_KEY_BYTES} bytes")]
    TooLong,
    #[error("it holds a character other than ASCII letters, digits and . _ ~ + / = -")]
    Alphabet,
    #[error("it is part of the redaction marker, so a redaction could recreate it")]
    MarkerCollision,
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
    #[error("endpoint `{endpoint}` has no key in {place}")]
    Missing { endpoint: EndpointId, place: Place },
    #[error("endpoint `{endpoint}`: the key in {place} cannot be used: {problem}")]
    Unusable {
        endpoint: EndpointId,
        place: Place,
        problem: KeyProblem,
    },
    #[error("endpoint `{endpoint}`: the keychain: {source}")]
    Keychain {
        endpoint: EndpointId,
        source: KeychainError,
    },
    #[error("endpoint `{endpoint}`: {}: {source}", path.display())]
    File {
        endpoint: EndpointId,
        path: PathBuf,
        source: file::FileError,
    },
    #[error(
        "endpoint `{endpoint}`: {}: {source}; and what it held could not be put back: {restore}",
        path.display()
    )]
    Unrestored {
        endpoint: EndpointId,
        path: PathBuf,
        source: file::FileError,
        restore: file::FileError,
    },
}

/// Where a saved key went, and how to take it back.
#[derive(Debug)]
pub(crate) struct Saved {
    pub(crate) kept: Kept,
    pub(crate) undo: Undo,
}

/// Where a saved key went.
#[derive(Debug)]
pub(crate) enum Kept {
    Keychain,
    /// The private file, and why the keychain was passed over.
    File(KeychainError),
}

impl Kept {
    /// Where the configuration says the key is kept.
    pub(crate) const fn source(&self) -> KeySource {
        match self {
            Self::Keychain => KeySource::Keychain,
            Self::File(_) => KeySource::File,
        }
    }
}

/// The keychain, the private key files, and the environment.
pub(crate) struct KeyStore<'a> {
    keychain: &'a dyn Keychain,
    /// The configuration directory, whose `keys` directory holds the files.
    dir: &'a Path,
    variable: &'a dyn Fn(&str) -> Option<OsString>,
}

impl<'a> KeyStore<'a> {
    /// A store over `keychain`, with private files under `dir` and
    /// variables looked up with `variable`.
    pub(crate) fn new(
        keychain: &'a dyn Keychain,
        dir: &'a Path,
        variable: &'a dyn Fn(&str) -> Option<OsString>,
    ) -> Self {
        Self {
            keychain,
            dir,
            variable,
        }
    }

    /// The private file that holds `endpoint`'s key.
    pub(crate) fn file(&self, endpoint: &EndpointId) -> PathBuf {
        self.dir.join(KEYS_DIR).join(endpoint.as_str())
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
        let unusable = |problem| KeyError::Unusable {
            endpoint: endpoint.clone(),
            place: place.clone(),
            problem,
        };
        let text = match source {
            KeySource::Keychain => {
                self.keychain
                    .read(endpoint.as_str())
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
                    .map_err(|_| unusable(KeyProblem::NotText))?
            }
            KeySource::Env(name) => (self.variable)(name)
                .map(OsString::into_string)
                .transpose()
                .map_err(|_| unusable(KeyProblem::NotText))?,
        };
        let text = text.ok_or_else(|| KeyError::Missing {
            endpoint: endpoint.clone(),
            place: place.clone(),
        })?;
        Key::new(text).map_err(unusable)
    }

    /// Saves `key` for `endpoint` in the keychain, read back to be sure, or
    /// in the private file when the keychain cannot take it. The returned
    /// [`Undo`] puts back what was there.
    ///
    /// # Errors
    ///
    /// Returns [`KeyError::File`] when the keychain failed and the private
    /// file could not be read or written either, and [`KeyError::Keychain`]
    /// when the keychain kept something else and could not be put back.
    pub(crate) fn save(&self, endpoint: &EndpointId, key: &Key) -> Result<Saved, KeyError> {
        let keychain_error = match self.save_in_keychain(endpoint, key)? {
            Ok(undo) => {
                return Ok(Saved {
                    kept: Kept::Keychain,
                    undo,
                });
            }
            Err(error) => error,
        };
        let path = self.file(endpoint);
        let failed = |source| KeyError::File {
            endpoint: endpoint.clone(),
            path: path.clone(),
            source,
        };
        let previous = file::read(&path).map_err(failed)?;
        if let Err(source) = file::write(&path, format!("{}\n", key.0).as_bytes()) {
            // The write may have replaced the file before it failed, so what
            // the file held goes back.
            let restored = match &previous {
                Some(bytes) => file::write(&path, bytes),
                None => file::remove(&path),
            };
            return Err(match restored {
                Ok(()) => failed(source),
                Err(restore) => KeyError::Unrestored {
                    endpoint: endpoint.clone(),
                    path,
                    source,
                    restore,
                },
            });
        }
        Ok(Saved {
            kept: Kept::File(keychain_error),
            undo: Undo::File(previous),
        })
    }

    /// Writes `key` to the keychain and reads it back; the keychain's own
    /// failure is the inner error, so that the file can be tried instead.
    fn save_in_keychain(
        &self,
        endpoint: &EndpointId,
        key: &Key,
    ) -> Result<Result<Undo, KeychainError>, KeyError> {
        let account = endpoint.as_str();
        let previous = match self.keychain.read(account) {
            Ok(previous) => previous,
            Err(error) => return Ok(Err(error)),
        };
        let undo = Undo::Keychain(previous);
        if let Err(error) = self.keychain.write(account, &key.0) {
            // A write can take effect and still fail; what the keychain held
            // goes back before the file is tried.
            self.undo(endpoint, undo)?;
            return Ok(Err(error));
        }
        let error = match self.keychain.read(account) {
            Ok(Some(back)) if back == key.0 => return Ok(Ok(undo)),
            Ok(Some(_) | None) => KeychainError::Lost,
            Err(error) => error,
        };
        // The keychain holds something it was not given; what it had goes
        // back before the file is tried.
        self.undo(endpoint, undo)?;
        Ok(Err(error))
    }

    /// Puts back what a save of `endpoint`'s key replaced.
    ///
    /// # Errors
    ///
    /// Returns [`KeyError`] when the keychain or the file cannot be
    /// changed back.
    pub(crate) fn undo(&self, endpoint: &EndpointId, undo: Undo) -> Result<(), KeyError> {
        let account = endpoint.as_str();
        let keychain_failed = |source| KeyError::Keychain {
            endpoint: endpoint.clone(),
            source,
        };
        let path = self.file(endpoint);
        let file_failed = |source| KeyError::File {
            endpoint: endpoint.clone(),
            path: path.clone(),
            source,
        };
        match undo {
            Undo::Keychain(Some(previous)) => self
                .keychain
                .write(account, &previous)
                .map_err(keychain_failed),
            Undo::Keychain(None) => self.keychain.delete(account).map_err(keychain_failed),
            Undo::File(Some(previous)) => file::write(&path, &previous).map_err(file_failed),
            Undo::File(None) => file::remove(&path).map_err(file_failed),
        }
    }
}

/// What a save replaced, to put back when what follows it fails; never
/// shown.
pub(crate) enum Undo {
    /// What the keychain held, if anything.
    Keychain(Option<String>),
    /// What the private file held, if it existed.
    File(Option<Vec<u8>>),
}

impl fmt::Debug for Undo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Undo([withheld])")
    }
}

#[cfg(test)]
mod tests;
