//! The computer's side of the remote that outlives a session: its key pair
//! and its room at the relay, made on first use, the relays' secrets, and
//! the pre-shared key each paired phone reconnects with. They're kept
//! together, as a provider key is, in the keychain or, where it can't take
//! the first of them, in private files in the configuration's `keys`
//! folder, and `[remote] secrets` records which. Every read goes only to
//! that place, so a keychain that fails is never taken for one holding
//! nothing.

use std::cell::Cell;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use openclank_noise::{KEY_LENGTH, KeyPair, PublicKey, ROOM_LENGTH, Secret};

use crate::keys::file::{self, FileError};
use crate::keys::{KEYS_DIR, Keychain, KeychainError};

/// The account of the computer's key pair and room. An endpoint's
/// identifier has no `.`, so neither account is an endpoint's.
const COMPUTER: &str = "remote.computer";

/// The account of your relay's secret.
const RELAY: &str = "remote.relay";

/// The account of the secret of the relay this computer runs for a tunnel.
const LOCAL: &str = "remote.local";

/// The start of the account of a paired phone's pre-shared key, which its
/// public key in hex ends.
const PHONE: &str = "remote.phone.";

/// Where the remote's secrets are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kept {
    Keychain,
    File,
}

impl Kept {
    /// As `[remote] secrets` spells it.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Keychain => "keychain",
            Self::File => "file",
        }
    }
}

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
    #[error("the keychain that holds the remote's secret: {0}")]
    Keychain(KeychainError),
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
    /// Where they're kept; `None` until the first is.
    kept: Cell<Option<Kept>>,
}

impl<'a> Secrets<'a> {
    /// The secrets kept in `kept`, as `[remote] secrets` records it.
    pub(crate) const fn new(keychain: &'a dyn Keychain, dir: &'a Path, kept: Option<Kept>) -> Self {
        Self {
            keychain,
            dir,
            kept: Cell::new(kept),
        }
    }

    /// Where they're kept now, for `[remote] secrets` to record.
    pub(crate) const fn kept_in(&self) -> Option<Kept> {
        self.kept.get()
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

    /// The secret of the relay this computer runs for a tunnel, made the
    /// first time it's asked for and kept as the others are.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] when it can't be read, made or kept.
    pub(crate) fn local_secret(&self) -> Result<String, SecretError> {
        if let Some(secret) = self.read(LOCAL)? {
            return Ok(secret);
        }
        let mut bits = [0; 32];
        getrandom::fill(&mut bits)?;
        let secret = openclank_noise::hex(&bits);
        self.write(LOCAL, &secret)?;
        Ok(secret)
    }

    /// The pre-shared key of the phone whose public key is `phone`; none
    /// while it has none.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] when it can't be read.
    pub(crate) fn phone(&self, phone: &PublicKey) -> Result<Option<Secret>, SecretError> {
        let account = phone_account(phone);
        let Some(text) = self.read(&account)? else {
            return Ok(None);
        };
        STANDARD_NO_PAD
            .decode(text)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .map(|bytes| Some(Secret::from_bytes(bytes)))
            .ok_or_else(|| SecretError::Unreadable(self.file(&account)))
    }

    /// Keeps `secret` as the pre-shared key of the phone whose public key
    /// is `phone`.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] when it can't be kept.
    pub(crate) fn keep_phone(&self, phone: &PublicKey, secret: &Secret) -> Result<(), SecretError> {
        self.write(
            &phone_account(phone),
            &STANDARD_NO_PAD.encode(secret.bytes()),
        )
    }

    /// Removes the pre-shared key of the phone whose public key is `phone`,
    /// if one is kept.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError`] when it can't be removed.
    pub(crate) fn forget_phone(&self, phone: &PublicKey) -> Result<(), SecretError> {
        let account = phone_account(phone);
        match self.kept.get() {
            None => Ok(()),
            Some(Kept::Keychain) => self
                .keychain
                .delete(&account)
                .map_err(SecretError::Keychain),
            Some(Kept::File) => {
                let path = self.file(&account);
                file::remove(&path).map_err(|source| SecretError::File { path, source })
            }
        }
    }

    /// The relays' secrets this computer keeps, for the redactor to mask.
    /// A secret that can't be read now isn't known to this process, so
    /// there's nothing of it to mask, and it's left out.
    pub(crate) fn kept(&self) -> Vec<String> {
        [RELAY, LOCAL]
            .into_iter()
            .filter_map(|account| self.read(account).ok().flatten())
            .collect()
    }

    /// What `account` holds, in the place they're kept; none while nothing
    /// is.
    fn read(&self, account: &str) -> Result<Option<String>, SecretError> {
        match self.kept.get() {
            None => Ok(None),
            Some(Kept::Keychain) => self.keychain.read(account).map_err(SecretError::Keychain),
            Some(Kept::File) => {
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
        }
    }

    /// Keeps `text` under `account` in the place they're kept. The first
    /// one chooses it: the keychain, read back to be sure, or the private
    /// file when the keychain can't take it.
    fn write(&self, account: &str, text: &str) -> Result<(), SecretError> {
        let path = self.file(account);
        let in_file = || {
            file::write(&path, format!("{text}\n").as_bytes()).map_err(|source| SecretError::File {
                path: path.clone(),
                source,
            })
        };
        let in_keychain = || {
            self.keychain
                .write(account, text)
                .and_then(|()| self.keychain.read(account))
                .and_then(|back| match back {
                    Some(back) if back == text => Ok(()),
                    _ => Err(KeychainError::Lost),
                })
        };
        match self.kept.get() {
            Some(Kept::Keychain) => in_keychain().map_err(SecretError::Keychain),
            Some(Kept::File) => in_file(),
            None => {
                let chosen = if in_keychain().is_ok() {
                    Kept::Keychain
                } else {
                    in_file()?;
                    Kept::File
                };
                self.kept.set(Some(chosen));
                Ok(())
            }
        }
    }

    fn file(&self, account: &str) -> PathBuf {
        self.dir.join(KEYS_DIR).join(account)
    }
}

/// The account of the pre-shared key of the phone whose public key is
/// `phone`.
fn phone_account(phone: &PublicKey) -> String {
    format!("{PHONE}{}", openclank_noise::hex(phone))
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
