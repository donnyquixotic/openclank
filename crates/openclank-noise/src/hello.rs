//! The hello: the plaintext the phone sends before each handshake, saying
//! which handshake follows and, for a reconnection, which phone it is. Both
//! handshakes bind it, so a relay that changes it fails them.

use crate::{KEY_LENGTH, PublicKey};

/// The protocol's version, the hello's first byte; an end that reads
/// another asks for the relay to be updated.
pub const VERSION: u8 = 1;

/// The second byte of a pairing's hello.
const PAIRING: u8 = 0;

/// The second byte of a reconnection's hello, before the phone's key.
const RECONNECTING: u8 = 1;

/// Which handshake follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hello {
    /// A pairing, with the QR code's secret.
    Pairing,
    /// A reconnection by the phone whose key this is.
    Reconnecting(PublicKey),
}

/// Why a hello can't be read.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum HelloError {
    /// It's of another version of the protocol.
    #[error("the other end speaks version {0} of the remote, and this one {VERSION}")]
    Version(u8),
    /// It isn't a hello.
    #[error("the other end's hello can't be read")]
    Malformed,
}

impl Hello {
    /// The bytes sent.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Self::Pairing => vec![VERSION, PAIRING],
            Self::Reconnecting(phone) => [&[VERSION, RECONNECTING], phone.as_slice()].concat(),
        }
    }

    /// The hello `bytes` are.
    ///
    /// # Errors
    ///
    /// Returns [`HelloError::Version`] for another version's, whatever
    /// follows, and [`HelloError::Malformed`] for anything else that isn't a
    /// hello.
    pub const fn from_bytes(bytes: &[u8]) -> Result<Self, HelloError> {
        match bytes {
            [VERSION, PAIRING] => Ok(Self::Pairing),
            [VERSION, RECONNECTING, phone @ ..] if phone.len() == KEY_LENGTH => {
                let mut key = [0; KEY_LENGTH];
                key.copy_from_slice(phone);
                Ok(Self::Reconnecting(key))
            }
            [VERSION, ..] | [] => Err(HelloError::Malformed),
            [other, ..] => Err(HelloError::Version(*other)),
        }
    }
}
