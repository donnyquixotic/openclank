//! What the QR code adds to the page's address, after a `#` so the page's
//! server never sees it: the computer's room at the relay, its public key
//! and the pairing's one-time secret, in unpadded base64url, joined by dots,
//! the shortest the QR code can carry them in.

use std::fmt::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::{KEY_LENGTH, PublicKey, Secret};

/// The length of a room's name at the relay, in bytes.
pub const ROOM_LENGTH: usize = 16;

/// The room, the key and the secret a pairing's QR code carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// The computer's room at the relay.
    pub room: [u8; ROOM_LENGTH],
    /// The computer's public key, which the phone checks the handshake
    /// against.
    pub computer: PublicKey,
    /// The pairing's one-time secret.
    pub secret: Secret,
}

/// A fragment that isn't a pairing's.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("this address isn't a pairing's; scan the QR code again")]
pub struct NotALink;

impl Link {
    /// The fragment, without its `#`.
    #[must_use]
    pub fn fragment(&self) -> String {
        [
            self.room.as_slice(),
            self.computer.as_slice(),
            self.secret.bytes(),
        ]
        .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
        .join(".")
    }

    /// The link `fragment`, without its `#`, carries.
    ///
    /// # Errors
    ///
    /// Returns [`NotALink`] when it isn't three parts of the right lengths in
    /// unpadded base64url, each spelled as [`Link::fragment`] spells it.
    pub fn from_fragment(fragment: &str) -> Result<Self, NotALink> {
        let mut parts = fragment.split('.');
        let mut next = || parts.next().ok_or(NotALink);
        let (room, computer, secret) = (next()?, next()?, next()?);
        if parts.next().is_some() {
            return Err(NotALink);
        }
        Ok(Self {
            room: decoded(room)?,
            computer: decoded(computer)?,
            secret: Secret::from_bytes(decoded::<KEY_LENGTH>(secret)?),
        })
    }
}

/// The `N` bytes `text`, in unpadded base64url, spells.
fn decoded<const N: usize>(text: &str) -> Result<[u8; N], NotALink> {
    URL_SAFE_NO_PAD
        .decode(text)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(NotALink)
}

/// `bytes` in lowercase hex, as the relay's addresses and the page's storage
/// spell them.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// The `N` bytes `text`, in lowercase hex, spells.
///
/// # Errors
///
/// Returns [`NotALink`] when it isn't `N` bytes in lowercase hex.
pub fn unhex<const N: usize>(text: &str) -> Result<[u8; N], NotALink> {
    let digits = text.as_bytes();
    if digits.len() != N * 2 {
        return Err(NotALink);
    }
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(NotALink),
    };
    let mut bytes = [0; N];
    for (byte, [high, low]) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = digit(*high)? << 4 | digit(*low)?;
    }
    Ok(bytes)
}
