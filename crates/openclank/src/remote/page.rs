//! A page at the relay, as the session sees it: the hello it sends first,
//! then the pairing handshake, with the QR code's one-time secret and your
//! confirmation at the desk, or the handshake that reconnects a paired phone
//! with the pre-shared key it made when it paired; then the encrypted
//! channel.

use std::time::{Duration, Instant};

use openclank_noise::{Channel, Code, Frame, Handshake, Hello, KeyPair, PublicKey, Secret, Side};

use super::identity::SecretError;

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

    /// When it stops being good.
    fn deadline(&self) -> Instant {
        self.made + GOOD_FOR
    }
}

/// A phone that finished pairing, waiting for the desk's answer.
#[derive(Debug)]
pub(crate) struct Paired {
    pub(crate) name: String,
    pub(crate) code: Code,
    pub(crate) key: PublicKey,
    /// The pre-shared key the phone made for its reconnects.
    pub(crate) secret: Secret,
}

/// What a page has got to.
pub(crate) enum Page {
    /// Nothing yet, or what it had was dropped: the next message is a hello.
    Waiting,
    /// Pairing, its next message the handshake's first or last, which
    /// must come before the offer's deadline.
    Pairing(Handshake, Instant),
    /// Reconnecting a paired phone, its next message the first.
    Reconnecting(Handshake),
    /// Paired, waiting for the desk to confirm the phone.
    Asking(Paired, Channel),
    Connected(Channel),
}

/// What a page's message gives the session.
#[derive(Debug)]
pub(crate) enum FromPage {
    /// The handshake's reply to send back, if it has one.
    Reply(Option<Vec<u8>>),
    /// A message the phone sent on the channel, opened.
    Text(Vec<u8>),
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
    /// A paired phone's pre-shared key can't be read now, which doesn't
    /// make it unpaired.
    #[error(transparent)]
    Secret(#[from] SecretError),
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
    /// giving a phone's pre-shared key, none when its key isn't a paired
    /// phone's; returns the reply to send,
    /// or what the phone sent on the channel, which it may do while the
    /// desk is still asked about it. A hello always starts anew, dropping
    /// what the page had.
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
        paired: impl FnOnce(&PublicKey) -> Result<Option<Secret>, SecretError>,
    ) -> Result<FromPage, PageError> {
        let was = std::mem::replace(self, Self::Waiting);
        let Ok(frame) = Frame::from_bytes(bytes) else {
            // On an open channel, only the relay could have sent it.
            return Err(if matches!(was, Self::Asking(..) | Self::Connected(_)) {
                PageError::Tampered
            } else {
                PageError::Unexpected
            });
        };
        let (page, reply) = match (was, frame) {
            (_, Frame::Hello(hello)) => (start(&hello, keys, offer, paired)?, None),
            (Self::Pairing(mut handshake, deadline), Frame::Handshake(message)) => {
                if Instant::now() >= deadline {
                    return Err(PageError::NoOffer);
                }
                let payload = handshake.read(&message)?;
                if handshake.is_finished() {
                    let (secret, name) = openclank_noise::introduced(&payload)?;
                    let name = name.to_owned();
                    let channel = handshake.finish()?;
                    let paired = Paired {
                        name,
                        code: channel.code(),
                        key: *channel.remote(),
                        secret,
                    };
                    (Self::Asking(paired, channel), None)
                } else {
                    let reply = Frame::Handshake(handshake.write(b"")?).to_bytes();
                    (Self::Pairing(handshake, deadline), Some(reply))
                }
            }
            (Self::Reconnecting(mut handshake), Frame::Handshake(message)) => {
                handshake.read(&message)?;
                let reply = Frame::Handshake(handshake.write(b"")?).to_bytes();
                (Self::Connected(handshake.finish()?), Some(reply))
            }
            (Self::Asking(paired, mut channel), Frame::Sealed(message)) => {
                let text = channel.open(&message).map_err(|_| PageError::Tampered)?;
                *self = Self::Asking(paired, channel);
                return Ok(FromPage::Text(text));
            }
            (Self::Connected(mut channel), Frame::Sealed(message)) => {
                let text = channel.open(&message).map_err(|_| PageError::Tampered)?;
                *self = Self::Connected(channel);
                return Ok(FromPage::Text(text));
            }
            (Self::Asking(..) | Self::Connected(_), Frame::Handshake(_) | Frame::Refused(_)) => {
                return Err(PageError::Tampered);
            }
            // Only the session refuses.
            (_, Frame::Handshake(_) | Frame::Sealed(_) | Frame::Refused(_)) => {
                return Err(PageError::Unexpected);
            }
        };
        *self = page;
        Ok(FromPage::Reply(reply))
    }

    /// `text` sealed for the connected phone, as the frame to send it in;
    /// `None` with no phone connected.
    ///
    /// # Errors
    ///
    /// Returns why the channel couldn't seal it.
    pub(crate) fn seal(&mut self, text: &[u8]) -> Option<Result<Vec<u8>, openclank_noise::Error>> {
        match self {
            Self::Connected(channel) => Some(
                channel
                    .seal(text)
                    .map(|sealed| Frame::Sealed(sealed).to_bytes()),
            ),
            _ => None,
        }
    }

    /// The desk's answer to the phone this page asks to pair: on yes, the
    /// page is connected to it; on no, it waits for a hello again.
    pub(crate) fn answer(&mut self, yes: bool) {
        if let Self::Asking(_, channel) = std::mem::replace(self, Self::Waiting)
            && yes
        {
            *self = Self::Connected(channel);
        }
    }

    /// The connected phone's key.
    pub(crate) const fn key(&self) -> Option<&PublicKey> {
        match self {
            Self::Connected(channel) => Some(channel.remote()),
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

/// The phone whose reconnection `bytes` start, when they're its hello.
pub(crate) fn reconnecting(bytes: &[u8]) -> Option<PublicKey> {
    if let Ok(Frame::Hello(hello)) = Frame::from_bytes(bytes)
        && let Ok(Hello::Reconnecting(phone)) = Hello::from_bytes(&hello)
    {
        Some(phone)
    } else {
        None
    }
}

/// What a page's hello starts: a pairing, with the offer taken whether or
/// not it's still good, or a paired phone's reconnection with its
/// pre-shared key.
fn start(
    hello: &[u8],
    keys: &KeyPair,
    offer: &mut Option<Offer>,
    paired: impl FnOnce(&PublicKey) -> Result<Option<Secret>, SecretError>,
) -> Result<Page, PageError> {
    match Hello::from_bytes(hello)? {
        Hello::Pairing => {
            let offer = offer
                .take()
                .filter(|offer| Instant::now() < offer.deadline())
                .ok_or(PageError::NoOffer)?;
            let handshake = Handshake::pairing(Side::Computer, keys, &offer.secret, hello)?;
            Ok(Page::Pairing(handshake, offer.deadline()))
        }
        Hello::Reconnecting(phone) => {
            let secret = paired(&phone)?.ok_or(PageError::NotPaired)?;
            let handshake = Handshake::reconnecting(Side::Computer, keys, &phone, &secret, hello)?;
            Ok(Page::Reconnecting(handshake))
        }
    }
}

#[cfg(test)]
mod tests;
