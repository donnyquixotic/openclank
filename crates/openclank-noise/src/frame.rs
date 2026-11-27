//! How each message between the page and the session says what it holds:
//! one byte for its kind, then the bytes. A hello always starts anew, so a
//! page that opened again is told apart from a message on the channel.

/// One message, by kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// A [`crate::Hello`]'s bytes.
    Hello(Vec<u8>),
    /// A handshake message.
    Handshake(Vec<u8>),
    /// A message sealed on the channel.
    Sealed(Vec<u8>),
}

/// A message that isn't a frame.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the message isn't one the remote sends")]
pub struct NotAFrame;

const HELLO: u8 = 0;
const HANDSHAKE: u8 = 1;
const SEALED: u8 = 2;

impl Frame {
    /// The bytes sent.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let (kind, bytes) = match self {
            Self::Hello(bytes) => (HELLO, bytes),
            Self::Handshake(bytes) => (HANDSHAKE, bytes),
            Self::Sealed(bytes) => (SEALED, bytes),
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
            _ => Err(NotAFrame),
        }
    }
}
