//! The remote's encryption: the Noise handshake that pairs a phone, the one
//! that reconnects a paired phone, and the encrypted channel after either,
//! with what each end says on it: the phone's screen from the session, the
//! page's events from the page. The same code runs natively in `openclank`
//! and, compiled to WebAssembly, in the phone's page, so both ends speak it
//! byte for byte. The phone starts each handshake and the computer answers.

#[expect(
    missing_docs,
    reason = "events' fields and the key codes are named for what they hold"
)]
pub mod event;
mod frame;
mod hello;
mod link;
#[expect(
    missing_docs,
    reason = "a cell's and an update's fields are named for what they hold"
)]
pub mod update;

use std::fmt;
use std::time::Duration;

pub use event::{Event, NotAnEvent};
pub use frame::{Frame, NotAFrame, REPLACED, Refusal};
pub use hello::{Hello, HelloError, VERSION};
pub use link::{Link, NotALink, ROOM_LENGTH, hex, unhex};
use snow::resolvers::{CryptoResolver, DefaultResolver};
use snow::{Builder, HandshakeState, TransportState};
pub use update::{Cell, Closing, Color, NotFromTheSession, Style, Taken, Update};

/// The pattern that pairs a phone: each end learns the other's key, and the
/// QR code's one-time secret is mixed in last.
const PAIRING: &str = "Noise_XXpsk3_25519_AESGCM_SHA256";

/// The pattern that reconnects a paired phone: each end knows the other's
/// key already, and the pre-shared key the phone made when it paired is
/// mixed in first, so recorded sessions need it as well as a broken X25519.
const RECONNECTING: &str = "Noise_KKpsk0_25519_AESGCM_SHA256";

/// The longest message either end sends, as Noise and the relay bound it.
pub const LONGEST_MESSAGE: usize = 65_535;

/// The bytes a sealed message adds to its plaintext: its tag.
const TAG: usize = 16;

/// The longest plaintext a channel message carries: what fits, with its
/// tag and its frame's kind, in the longest message.
pub const LONGEST_TEXT: usize = LONGEST_MESSAGE - TAG - 1;

/// The message each end sends on the channel every [`STILL_HERE_EVERY`]
/// while the phone is connected, which says nothing but that it is; no
/// event or word from the session starts with its byte.
pub const STILL_HERE: [u8; 1] = [0xff];

/// How often each end says it's still here.
pub const STILL_HERE_EVERY: Duration = Duration::from_secs(10);

/// How long an end hears nothing from a connected other before it takes
/// that end to be gone: three of its messages missed.
pub const GONE_AFTER: Duration = Duration::from_secs(30);

/// The length of a key, either half of a key pair, and of a [`Secret`].
pub const KEY_LENGTH: usize = 32;

/// A public key.
pub type PublicKey = [u8; KEY_LENGTH];

/// The longest name a phone gives itself, in characters.
pub const LONGEST_NAME: usize = 40;

/// Why a handshake or a channel failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The other end sent what the handshake or the channel can't accept:
    /// an altered, injected, replayed or reordered message, or a wrong key
    /// or secret.
    #[error("the remote's encryption failed: {0}")]
    Noise(#[from] snow::Error),
    /// The system's random source failed.
    #[error("no random bytes could be had")]
    Random,
    /// The other end's key isn't the one this end expected.
    #[error("the other end's key isn't the one expected")]
    WrongKey,
    /// The plaintext is longer than [`LONGEST_TEXT`].
    #[error("a message of {0} bytes is longer than the channel carries")]
    TooLong(usize),
    /// The pairing's last message isn't a phone's introduction.
    #[error(
        "the phone's pairing didn't end with a secret and a name of one line of at most {LONGEST_NAME} characters"
    )]
    Introduction,
}

/// What a phone sends in its pairing's last message: `secret`, the
/// pre-shared key it made for its reconnects, then `name`, what it calls
/// itself.
#[must_use]
pub fn introduction(secret: &Secret, name: &str) -> Vec<u8> {
    [secret.bytes(), name.as_bytes()].concat()
}

/// The pre-shared key and the name a pairing's last message carries, as
/// [`introduction`] wrote them. The name, for the desk to show, is text of
/// one to [`LONGEST_NAME`] characters, none of them a control character,
/// which could move the desk's cursor.
///
/// # Errors
///
/// Returns [`Error::Introduction`] for anything else.
pub fn introduced(payload: &[u8]) -> Result<(Secret, &str), Error> {
    let (secret, name) = payload
        .split_first_chunk::<KEY_LENGTH>()
        .ok_or(Error::Introduction)?;
    let name = std::str::from_utf8(name).map_err(|_| Error::Introduction)?;
    let length = name.chars().count();
    if (1..=LONGEST_NAME).contains(&length) && !name.chars().any(char::is_control) {
        Ok((Secret(*secret), name))
    } else {
        Err(Error::Introduction)
    }
}

/// Which end of the remote this is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The phone's page, which starts each handshake.
    Phone,
    /// The computer, which answers.
    Computer,
}

/// An end's long-term key pair.
#[derive(Clone)]
pub struct KeyPair {
    private: [u8; KEY_LENGTH],
    public: PublicKey,
}

impl KeyPair {
    /// A new key pair from the system's random source.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Noise`] when the random source fails.
    pub fn generate() -> Result<Self, Error> {
        let pair = Builder::new(params(PAIRING)?).generate_keypair()?;
        Ok(Self {
            private: key(&pair.private)?,
            public: key(&pair.public)?,
        })
    }

    /// The key pair whose halves are `private` and `public`, as
    /// [`Self::private`] and [`Self::public`] gave them.
    #[must_use]
    pub const fn from_halves(private: [u8; KEY_LENGTH], public: PublicKey) -> Self {
        Self { private, public }
    }

    /// The private half, for the store that keeps it.
    #[must_use]
    pub const fn private(&self) -> &[u8; KEY_LENGTH] {
        &self.private
    }

    /// The public half, which the other end learns.
    #[must_use]
    pub const fn public(&self) -> &PublicKey {
        &self.public
    }
}

impl fmt::Debug for KeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyPair")
            .field("public", &self.public)
            .finish_non_exhaustive()
    }
}

/// A secret of [`KEY_LENGTH`] random bytes: the one-time secret a pairing's
/// QR code carries, or the pre-shared key a paired phone reconnects with.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret([u8; KEY_LENGTH]);

impl Secret {
    /// A new secret from the system's random source.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Random`] when the random source fails.
    pub fn generate() -> Result<Self, Error> {
        let mut bytes = [0; KEY_LENGTH];
        DefaultResolver
            .resolve_rng()
            .ok_or(Error::Random)?
            .try_fill_bytes(&mut bytes)
            .map_err(|_| Error::Random)?;
        Ok(Self(bytes))
    }

    /// The secret whose bytes are `bytes`, as read from a QR code or from
    /// where it was kept.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; KEY_LENGTH]) -> Self {
        Self(bytes)
    }

    /// The bytes, for the QR code or the store that keeps it.
    #[must_use]
    pub const fn bytes(&self) -> &[u8; KEY_LENGTH] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret")
    }
}

/// The four digits both ends show once a pairing's handshake is done, so
/// the desk can see it's confirming that phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Code(u32);

impl Code {
    /// The code a handshake whose hash is `hash` shows: its first four
    /// bytes, modulo 10,000, whose bias is under one in four hundred
    /// thousand.
    fn of(hash: &[u8]) -> Self {
        Self(
            hash.first_chunk()
                .map_or(0, |first| u32::from_be_bytes(*first))
                % 10_000,
        )
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}", self.0)
    }
}

/// A handshake under way.
pub struct Handshake {
    state: HandshakeState,
}

impl Handshake {
    /// The pairing handshake with `secret`, from the QR code, binding
    /// `hello`, the plaintext the phone sent first, so neither end accepts
    /// one the relay changed.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Noise`] when the handshake can't be set up.
    pub fn pairing(
        side: Side,
        keys: &KeyPair,
        secret: &Secret,
        hello: &[u8],
    ) -> Result<Self, Error> {
        start(builder(PAIRING, keys, hello)?.psk(3, &secret.0)?, side)
    }

    /// The handshake that reconnects to `remote`, the other end's key from
    /// its pairing, with `secret`, the pre-shared key the phone made then,
    /// binding `hello` as [`Self::pairing`] does.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Noise`] when the handshake can't be set up.
    pub fn reconnecting(
        side: Side,
        keys: &KeyPair,
        remote: &PublicKey,
        secret: &Secret,
        hello: &[u8],
    ) -> Result<Self, Error> {
        let builder = builder(RECONNECTING, keys, hello)?
            .remote_public_key(remote)?
            .psk(0, &secret.0)?;
        start(builder, side)
    }

    /// The next message to send, carrying `payload`, which is encrypted
    /// once the pattern allows.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Noise`] when it isn't this end's turn or the
    /// payload is too long.
    pub fn write(&mut self, payload: &[u8]) -> Result<Vec<u8>, Error> {
        let mut message = vec![0; LONGEST_MESSAGE];
        let length = self.state.write_message(payload, &mut message)?;
        message.truncate(length);
        Ok(message)
    }

    /// The payload of `message`, the other end's next.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Noise`] when it isn't the other end's turn or the
    /// message fails to authenticate.
    pub fn read(&mut self, message: &[u8]) -> Result<Vec<u8>, Error> {
        let mut payload = vec![0; LONGEST_MESSAGE];
        let length = self.state.read_message(message, &mut payload)?;
        payload.truncate(length);
        Ok(payload)
    }

    /// Whether every message of the pattern has been written or read.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.state.is_handshake_finished()
    }

    /// The channel the finished handshake leads to.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Noise`] when the handshake isn't finished.
    pub fn finish(self) -> Result<Channel, Error> {
        let code = Code::of(self.state.get_handshake_hash());
        let remote = key(self.state.get_remote_static().unwrap_or_default())?;
        Ok(Channel {
            transport: self.state.into_transport_mode()?,
            code,
            remote,
        })
    }
}

/// The encrypted channel a finished handshake leads to. Each message is
/// sealed in order and opened in order. A message that fails to open was
/// altered or forged on the way, so its caller drops the channel and closes
/// the connection: the channel itself would open the next message.
pub struct Channel {
    transport: TransportState,
    code: Code,
    remote: PublicKey,
}

impl Channel {
    /// The four digits this handshake shows at both ends.
    #[must_use]
    pub const fn code(&self) -> Code {
        self.code
    }

    /// The other end's public key.
    #[must_use]
    pub const fn remote(&self) -> &PublicKey {
        &self.remote
    }

    /// This channel, once the other end's key is `expected`, as the QR
    /// code gave the phone the computer's.
    ///
    /// # Errors
    ///
    /// Returns [`Error::WrongKey`] when it isn't.
    pub fn expecting(self, expected: &PublicKey) -> Result<Self, Error> {
        if &self.remote == expected {
            Ok(self)
        } else {
            Err(Error::WrongKey)
        }
    }

    /// `text`, sealed as the next message.
    ///
    /// # Errors
    ///
    /// Returns [`Error::TooLong`] past [`LONGEST_TEXT`].
    pub fn seal(&mut self, text: &[u8]) -> Result<Vec<u8>, Error> {
        if text.len() > LONGEST_TEXT {
            return Err(Error::TooLong(text.len()));
        }
        let mut message = vec![0; text.len() + TAG];
        let length = self.transport.write_message(text, &mut message)?;
        message.truncate(length);
        Ok(message)
    }

    /// The text of `message`, the other end's next.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Noise`] when it was altered, injected, replayed or
    /// reordered; the caller then drops the channel.
    pub fn open(&mut self, message: &[u8]) -> Result<Vec<u8>, Error> {
        let mut text = vec![0; message.len()];
        let length = self.transport.read_message(message, &mut text)?;
        text.truncate(length);
        Ok(text)
    }
}

/// The parameters `pattern` names.
fn params(pattern: &str) -> Result<snow::params::NoiseParams, Error> {
    Ok(pattern.parse()?)
}

/// A builder for `pattern` with `keys` and `hello` as its prologue.
fn builder<'a>(pattern: &str, keys: &'a KeyPair, hello: &'a [u8]) -> Result<Builder<'a>, Error> {
    Ok(Builder::new(params(pattern)?)
        .local_private_key(&keys.private)?
        .prologue(hello)?)
}

/// The handshake `builder` sets up, for `side`.
fn start(builder: Builder<'_>, side: Side) -> Result<Handshake, Error> {
    let state = match side {
        Side::Phone => builder.build_initiator()?,
        Side::Computer => builder.build_responder()?,
    };
    Ok(Handshake { state })
}

/// `bytes` as a key, or [`snow::Error::Input`] when it isn't one's length.
fn key(bytes: &[u8]) -> Result<[u8; KEY_LENGTH], Error> {
    bytes
        .try_into()
        .map_err(|_| Error::Noise(snow::Error::Input))
}

#[cfg(test)]
mod tests;
