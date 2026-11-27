//! What the QR code adds to the page's address, after a `#` so the page's
//! server never sees it: the computer's room at the relay, its public key
//! and the pairing's one-time secret, in hex, joined by dots.

use std::fmt::Write as _;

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
        format!(
            "{}.{}.{}",
            hex(&self.room),
            hex(&self.computer),
            hex(self.secret.bytes())
        )
    }

    /// The link `fragment`, without its `#`, carries.
    ///
    /// # Errors
    ///
    /// Returns [`NotALink`] when it isn't three parts of the right lengths in
    /// lowercase hex.
    pub fn from_fragment(fragment: &str) -> Result<Self, NotALink> {
        let mut parts = fragment.split('.');
        let mut next = || parts.next().ok_or(NotALink);
        let (room, computer, secret) = (next()?, next()?, next()?);
        if parts.next().is_some() {
            return Err(NotALink);
        }
        Ok(Self {
            room: unhex(room)?,
            computer: unhex(computer)?,
            secret: Secret::from_bytes(unhex::<KEY_LENGTH>(secret)?),
        })
    }
}

/// `bytes` in lowercase hex, as a link spells them.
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
