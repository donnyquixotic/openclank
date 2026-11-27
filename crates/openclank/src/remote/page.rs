//! A page at the relay, as the session sees it: the hello it sends first,
//! then the pairing handshake, with the QR code's one-time secret and your
//! confirmation at the desk, or the handshake that reconnects a paired phone;
//! then the encrypted channel.

use std::time::{Duration, Instant};

use openclank_noise::{Channel, Code, Frame, Handshake, Hello, KeyPair, PublicKey, Secret, Side};

/// How long a pairing's QR code is good for.
pub(crate) const GOOD_FOR: Duration = Duration::from_mins(5);

/// The QR code's one-time secret, and when it was made.
#[derive(Clone, Debug)]
pub(crate) struct Offer {
    pub(crate) secret: Secret,
    made: Instant,
}

impl Offer {
    /// A new offer, good for [`GOOD_FOR`] and one phone.
    ///
    /// # Errors
    ///
    /// Returns why no secret could be made.
    pub(crate) fn new() -> Result<Self, openclank_noise::Error> {
        Ok(Self {
            secret: Secret::generate()?,
            made: Instant::now(),
        })
    }

    /// Whether it's still good at `now`.
    fn good(&self, now: Instant) -> bool {
        now.duration_since(self.made) < GOOD_FOR
    }
}

/// A phone that finished pairing, waiting for the desk's answer.
#[derive(Debug)]
pub(crate) struct Paired {
    pub(crate) name: String,
    pub(crate) code: Code,
    pub(crate) key: PublicKey,
}

/// What a page has got to.
pub(crate) enum Page {
    /// Nothing yet, or what it had was dropped: the next message is a hello.
    Waiting,
    /// Pairing, its next message the handshake's first or last.
    Pairing(Handshake),
    /// Reconnecting as the phone named so, its next message the first.
    Reconnecting(Handshake, String),
    /// Paired, waiting for the desk to confirm the phone.
    Asking(Paired, Channel),
    /// Connected to the phone named so.
    Connected(String, Channel),
}

/// Why a page's message ends what it had.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PageError {
    #[error(transparent)]
    Hello(#[from] openclank_noise::HelloError),
    #[error(transparent)]
    Noise(#[from] openclank_noise::Error),
    #[error("no pairing is offered, or its code has expired or been used")]
    NoOffer,
    #[error("the phone isn't paired")]
    NotPaired,
    #[error("the page sent what doesn't come at this point")]
    Unexpected,
    /// A message on the encrypted channel failed to open: it was altered or
    /// forged on the way, so the connection is closed.
    #[error("a message from the phone failed to open")]
    Tampered,
}

impl Page {
    /// Takes in `bytes`, the page's next message, with `keys` the
    /// computer's, `offer` the QR code's, taken once used, and `paired`
    /// finding a paired phone's name by its key; returns the reply to send.
    /// A hello always starts anew, dropping what the page had.
    ///
    /// # Errors
    ///
    /// Returns why the page's handshake or channel ends; the page waits for
    /// a hello again, and a [`PageError::Tampered`] closes the connection.
    pub(crate) fn take(
        &mut self,
        bytes: &[u8],
        keys: &KeyPair,
        offer: &mut Option<Offer>,
        paired: impl Fn(&PublicKey) -> Option<String>,
    ) -> Result<Option<Vec<u8>>, PageError> {
        let frame = Frame::from_bytes(bytes).map_err(|_| PageError::Unexpected)?;
        let (page, reply) = match (std::mem::replace(self, Self::Waiting), frame) {
            (_, Frame::Hello(hello)) => (start(&hello, keys, offer, paired)?, None),
            (Self::Pairing(mut handshake), Frame::Handshake(message)) => {
                let payload = handshake.read(&message)?;
                if handshake.is_finished() {
                    let name = openclank_noise::phone_name(&payload)?.to_owned();
                    let channel = handshake.finish()?;
                    let paired = Paired {
                        name,
                        code: channel.code(),
                        key: *channel.remote(),
                    };
                    (Self::Asking(paired, channel), None)
                } else {
                    let reply = Frame::Handshake(handshake.write(b"")?).to_bytes();
                    (Self::Pairing(handshake), Some(reply))
                }
            }
            (Self::Reconnecting(mut handshake, name), Frame::Handshake(message)) => {
                handshake.read(&message)?;
                let reply = Frame::Handshake(handshake.write(b"")?).to_bytes();
                (Self::Connected(name, handshake.finish()?), Some(reply))
            }
            (Self::Connected(name, mut channel), Frame::Sealed(message)) => {
                channel.open(&message).map_err(|_| PageError::Tampered)?;
                (Self::Connected(name, channel), None)
            }
            (Self::Connected(..), Frame::Handshake(_)) => return Err(PageError::Tampered),
            (_, Frame::Handshake(_) | Frame::Sealed(_)) => return Err(PageError::Unexpected),
        };
        *self = page;
        Ok(reply)
    }

    /// The desk's answer to the phone this page asks to pair: on yes, the
    /// page is connected to it; on no, it waits for a hello again.
    pub(crate) fn answer(&mut self, yes: bool) -> Option<Paired> {
        match std::mem::replace(self, Self::Waiting) {
            Self::Asking(paired, channel) if yes => {
                *self = Self::Connected(paired.name.clone(), channel);
                Some(paired)
            }
            _ => None,
        }
    }

    /// The phone connected, by name.
    pub(crate) fn phone(&self) -> Option<&str> {
        match self {
            Self::Connected(name, _) => Some(name),
            _ => None,
        }
    }

    /// The connected phone's key.
    pub(crate) const fn key(&self) -> Option<&PublicKey> {
        match self {
            Self::Connected(_, channel) => Some(channel.remote()),
            _ => None,
        }
    }

    /// The phone waiting for the desk's answer.
    pub(crate) const fn asking(&self) -> Option<&Paired> {
        match self {
            Self::Asking(paired, _) => Some(paired),
            _ => None,
        }
    }
}

/// What a page's hello starts: a pairing, with the offer taken whether or
/// not it's still good, or a paired phone's reconnection.
fn start(
    hello: &[u8],
    keys: &KeyPair,
    offer: &mut Option<Offer>,
    paired: impl Fn(&PublicKey) -> Option<String>,
) -> Result<Page, PageError> {
    match Hello::from_bytes(hello)? {
        Hello::Pairing => {
            let offer = offer
                .take()
                .filter(|offer| offer.good(Instant::now()))
                .ok_or(PageError::NoOffer)?;
            Ok(Page::Pairing(Handshake::pairing(
                Side::Computer,
                keys,
                &offer.secret,
                hello,
            )?))
        }
        Hello::Reconnecting(phone) => {
            let name = paired(&phone).ok_or(PageError::NotPaired)?;
            let handshake = Handshake::reconnecting(Side::Computer, keys, &phone, hello)?;
            Ok(Page::Reconnecting(handshake, name))
        }
    }
}

#[cfg(test)]
mod tests;
