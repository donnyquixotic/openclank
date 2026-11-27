//! The computer's side of the remote that outlives a session: its key pair
//! and its room at the relay, made on first use, and the relay's token. Each
//! is kept as a provider key is, in the keychain or, where it can't take
//! them, in a private file in the configuration's `keys` folder.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use openclank_noise::{KEY_LENGTH, KeyPair, ROOM_LENGTH};

use crate::keys::file::{self, FileError};
use crate::keys::{KEYS_DIR, Keychain};

/// The account of the computer's key pair and room. An endpoint's
/// identifier has no `.`, so neither account is an endpoint's.
const COMPUTER: &str = "remote.computer";

/// The account of the relay's token.
const RELAY: &str = "remote.relay";

/// The computer's key pair and its room at the relay.
#[derive(Clone, Debug)]
pub(crate) struct Identity {
    pub(crate) keys: KeyPair,
    pub(crate) room: [u8; ROOM_LENGTH],
}

/// Why the remote's secrets can't be read or kept.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SecretError {
    #[error("the remote's secret in {}: {source}", .path.display())]
    File { path: PathBuf, source: FileError },
    #[error("the remote's secret in {}: it can't be read", .0.display())]
    Unreadable(PathBuf),
    #[error("the remote's key can't be made: {0}")]
    Key(#[from] openclank_noise::Error),
    #[error("the remote's room can't be made: {0}")]
    Random(#[from] getrandom::Error),
}

/// The keychain, and the private files beside the configuration.
pub(crate) struct Secrets<'a> {
    keychain: &'a dyn Keychain,
    /// The configuration directory.
    dir: &'a Path,
}

impl<'a> Secrets<'a> {
    pub(crate) const fn new(keychain: &'a dyn Keychain, dir: &'a Path) -> Self {
        Self { keychain, dir }
    }

    /// The computer's identity, made and kept the first time it's asked
    /// for.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] when it can't be read, made or kept.
    pub(crate) fn identity(&self) -> Result<Identity, SecretError> {
        if let Some(text) = self.read(COMPUTER)? {
            return parse(&text).ok_or_else(|| SecretError::Unreadable(self.file(COMPUTER)));
        }
        let mut room = [0; ROOM_LENGTH];
        getrandom::fill(&mut room)?;
        let identity = Identity {
            keys: KeyPair::generate()?,
            room,
        };
        let bytes = [
            identity.keys.private().as_slice(),
            identity.keys.public(),
            &identity.room,
        ]
        .concat();
        self.write(COMPUTER, &STANDARD_NO_PAD.encode(bytes))?;
        Ok(identity)
    }

    /// The relay's token, once a relay's line has been given.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] when it can't be read.
    pub(crate) fn token(&self) -> Result<Option<String>, SecretError> {
        self.read(RELAY)
    }

    /// Keeps `token` as the relay's.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] when it can't be kept.
    pub(crate) fn set_token(&self, token: &str) -> Result<(), SecretError> {
        self.write(RELAY, token)
    }

    /// What `account` holds: the keychain's, or where the keychain can't be
    /// reached or holds none, the private file's.
    fn read(&self, account: &str) -> Result<Option<String>, SecretError> {
        if let Ok(Some(text)) = self.keychain.read(account) {
            return Ok(Some(text));
        }
        let path = self.file(account);
        let bytes = file::read(&path).map_err(|source| SecretError::File {
            path: path.clone(),
            source,
        })?;
        bytes
            .map(|bytes| String::from_utf8(bytes).map(|text| text.trim().to_owned()))
            .transpose()
            .map_err(|_| SecretError::Unreadable(path))
    }

    /// Keeps `text` under `account` in the keychain, read back to be sure,
    /// or in the private file when the keychain can't take it.
    fn write(&self, account: &str, text: &str) -> Result<(), SecretError> {
        let kept = self
            .keychain
            .write(account, text)
            .and_then(|()| self.keychain.read(account));
        if matches!(kept, Ok(Some(back)) if back == text) {
            return Ok(());
        }
        let path = self.file(account);
        file::write(&path, format!("{text}\n").as_bytes())
            .map_err(|source| SecretError::File { path, source })
    }

    fn file(&self, account: &str) -> PathBuf {
        self.dir.join(KEYS_DIR).join(account)
    }
}

/// The identity `text` keeps: the private key, the public key and the
/// room, joined and in base64.
fn parse(text: &str) -> Option<Identity> {
    let bytes = STANDARD_NO_PAD.decode(text).ok()?;
    let (private, rest) = bytes.split_first_chunk::<KEY_LENGTH>()?;
    let (public, room) = rest.split_first_chunk::<KEY_LENGTH>()?;
    Some(Identity {
        keys: KeyPair::from_halves(*private, *public),
        room: room.try_into().ok()?,
    })
}
