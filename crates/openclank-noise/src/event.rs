//! What the page tells the session on the channel, led by a byte for its
//! kind as the session's updates are.

/// A message's first byte when it's a resize.
const RESIZE: u8 = 0;

/// Something that happened on the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The page's screen is `width` columns by `height` rows, as when it
    /// has just connected.
    Resize { width: u16, height: u16 },
}

/// Bytes that aren't an event.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the page sent what isn't an event")]
pub struct NotAnEvent;

impl Event {
    /// The bytes sent.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Self::Resize { width, height } => {
                [&[RESIZE][..], &width.to_le_bytes(), &height.to_le_bytes()].concat()
            }
        }
    }

    /// The event `bytes` are.
    ///
    /// # Errors
    ///
    /// Returns [`NotAnEvent`] for bytes that aren't one.
    pub const fn from_bytes(bytes: &[u8]) -> Result<Self, NotAnEvent> {
        match *bytes {
            [RESIZE, w0, w1, h0, h1] => Ok(Self::Resize {
                width: u16::from_le_bytes([w0, w1]),
                height: u16::from_le_bytes([h0, h1]),
            }),
            _ => Err(NotAnEvent),
        }
    }
}
