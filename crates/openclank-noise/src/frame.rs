//! How each message between the page and the session says what it holds:
//! one byte for its kind, then the bytes. A hello always starts anew, so a
//! page that opened again is told apart from a message on the channel. A
//! session that won't go on with a page says why in a refusal, in the
//! clear, since there's no channel yet to say it on.

/// One message, by kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// A [`crate::Hello`]'s bytes.
    Hello(Vec<u8>),
    /// A handshake message.
    Handshake(Vec<u8>),
    /// A message sealed on the channel.
    Sealed(Vec<u8>),
    /// Why the session won't go on with the page.
    Refused(Refusal),
}

/// Why the session won't go on with a page's hello or handshake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The session speaks this other version of the remote.
    Version(u8),
    /// The pairing's code has expired or was used.
    Expired,
    /// The phone reconnecting isn't paired, or was forgotten.
    NotPaired,
}

/// The close code the relay ends a page's connection with when another
/// page has taken its place.
pub const REPLACED: u16 = 4001;

/// A message that isn't a frame.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the message isn't one the remote sends")]
pub struct NotAFrame;

const HELLO: u8 = 0;
const HANDSHAKE: u8 = 1;
const SEALED: u8 = 2;
const REFUSED: u8 = 3;

impl Frame {
    /// The bytes sent.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let (kind, bytes) = match self {
            Self::Hello(bytes) => (HELLO, bytes),
            Self::Handshake(bytes) => (HANDSHAKE, bytes),
            Self::Sealed(bytes) => (SEALED, bytes),
            Self::Refused(Refusal::Version(version)) => return vec![REFUSED, 0, *version],
            Self::Refused(Refusal::Expired) => return vec![REFUSED, 1],
            Self::Refused(Refusal::NotPaired) => return vec![REFUSED, 2],
        };
        [&[kind], bytes.as_slice()].concat()
    }

    /// The frame `bytes` are.
    ///
    /// # Errors
    ///
    /// Returns [`NotAFrame`] for an empty message or an unknown kind.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NotAFrame> {
        let (kind, rest) = bytes.split_first().ok_or(NotAFrame)?;
        let rest = rest.to_vec();
        match *kind {
            HELLO => Ok(Self::Hello(rest)),
            HANDSHAKE => Ok(Self::Handshake(rest)),
            SEALED => Ok(Self::Sealed(rest)),
            REFUSED => match rest[..] {
                [0, version] => Ok(Self::Refused(Refusal::Version(version))),
                [1] => Ok(Self::Refused(Refusal::Expired)),
                [2] => Ok(Self::Refused(Refusal::NotPaired)),
                _ => Err(NotAFrame),
            },
            _ => Err(NotAFrame),
        }
    }
}
