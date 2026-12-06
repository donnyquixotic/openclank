//! The phone's side of the remote's protocol: the hello and handshake that
//! pair it from a QR code's link or reconnect it with the keys it kept, then
//! the channel, on which it hears the session's updates, its word that a
//! prompt was taken and its word that it's ending the connection, and sends
//! its events. A pairing is connected once the desk says yes, which the
//! session's first message on the channel shows.

use openclank_noise::event::Key;
use openclank_noise::{
    Channel, Closing, Error, Event, Frame, Handshake, Hello, KeyPair, LONGEST_TEXT, Link,
    PublicKey, ROOM_LENGTH, Refusal, STILL_HERE, Secret, Side, Taken, Update, hex, introduction,
    unhex,
};

/// What the page keeps of a paired phone, to reconnect it.
#[derive(Clone)]
pub struct Paired {
    /// The computer's room at the relay.
    pub room: [u8; ROOM_LENGTH],
    /// The computer's public key.
    pub computer: PublicKey,
    /// The phone's own key pair.
    pub keys: KeyPair,
    /// The pre-shared key the phone made when it paired, which each
    /// reconnection mixes in.
    pub secret: Secret,
}

impl Paired {
    /// It as the page stores it: room, computer key, private key, public
    /// key and pre-shared key, each in hex.
    #[must_use]
    pub fn to_text(&self) -> String {
        [
            hex(&self.room),
            hex(&self.computer),
            hex(self.keys.private()),
            hex(self.keys.public()),
            hex(self.secret.bytes()),
        ]
        .join(".")
    }

    /// What `text`, as [`Paired::to_text`] wrote it, keeps; `None` for
    /// anything else, such as a pairing kept before pre-shared keys.
    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        let parts: Vec<&str> = text.split('.').collect();
        let [room, computer, private, public, secret] = parts[..] else {
            return None;
        };
        Some(Self {
            room: unhex(room).ok()?,
            computer: unhex(computer).ok()?,
            keys: KeyPair::from_halves(unhex(private).ok()?, unhex(public).ok()?),
            secret: Secret::from_bytes(unhex(secret).ok()?),
        })
    }
}

/// How far the phone has got.
enum Stage {
    /// Pairing as `name`, the handshake's last message, which introduces
    /// the phone, to write.
    Pairing(Handshake, String),
    /// Paired, waiting for the desk's yes.
    Asked(Channel),
    /// Reconnecting, the handshake's answer to read.
    Reconnecting(Handshake),
    Connected(Channel),
}

/// The phone, talking to the session on one connection.
pub struct Phone {
    paired: Paired,
    /// `None` once a message has ended the connection.
    stage: Option<Stage>,
    /// The number of the last update message drawn on this connection,
    /// which its keys name; none at first, since the session numbers each
    /// connection's updates from 1.
    drawn: u64,
}

/// What a message from the session gives the page.
#[derive(Debug, PartialEq, Eq)]
pub enum Heard {
    /// A message to send back.
    Reply(Vec<u8>),
    /// The pairing's four digits, which the desk shows too.
    Code(String),
    /// The phone is connected: the desk said yes, or it reconnected.
    Connected,
    /// An update of the phone's screen, or part of one.
    Update(Update),
    /// The session took the prompt with this number.
    Taken(Taken),
    /// The session is ending the connection, and why.
    Closing(Closing),
    /// The session won't go on with this page, and why.
    Refused(Refusal),
}

impl Heard {
    /// Whether the page forgets the keys it kept on hearing this: only on
    /// the session's sealed word that the phone was forgotten, never on a
    /// refusal in the clear, which the relay could send.
    #[must_use]
    pub const fn forgets(&self) -> bool {
        matches!(self, Self::Closing(Closing::Forgotten))
    }
}

/// What the page says when the session runs another version of the remote.
pub const UPDATE_THE_RELAY: &str =
    "Update the relay: it serves another version of OpenClank than your computer runs.";

/// What the page does about a refusal.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Load the page again, keeping the pairing's link.
    Reload,
    /// Show this under the screen.
    Say(&'static str),
}

/// What the page does about `refusal`, `reloaded` when it has already
/// loaded itself again for one, `holding` while it holds what a reload
/// would lose: text in its box, or a prompt marked not confirmed. A page of
/// another version than the session's may be a copy the browser kept, so
/// it loads itself again once, when it holds nothing, before asking for
/// the relay to be updated.
#[must_use]
pub const fn refused(refusal: Refusal, reloaded: bool, holding: bool) -> Refused {
    match refusal {
        Refusal::Version(_) if !reloaded && !holding => Refused::Reload,
        Refusal::Version(_) => Refused::Say(UPDATE_THE_RELAY),
        Refusal::Expired => Refused::Say("This code has expired. /remote shows a new one."),
        Refusal::NotPaired => {
            Refused::Say("This phone isn't paired. Scan the code /remote shows to pair it.")
        }
    }
}

/// Why the page drops its connection and starts again.
#[derive(Debug, thiserror::Error)]
pub enum PhoneError {
    /// A handshake or channel message failed.
    #[error(transparent)]
    Noise(#[from] Error),
    /// The session sent what doesn't come at this point.
    #[error("the session sent what doesn't come at this point")]
    Unexpected,
}

impl Phone {
    /// A pairing as `name` from `link`, with a new key pair and a new
    /// pre-shared key; the messages that start it.
    ///
    /// # Errors
    ///
    /// Returns why no key pair, pre-shared key or handshake could be made.
    pub fn pair(link: &Link, name: &str) -> Result<(Self, Vec<Vec<u8>>), Error> {
        let keys = KeyPair::generate()?;
        let hello = Hello::Pairing.to_bytes();
        let mut handshake = Handshake::pairing(Side::Phone, &keys, &link.secret, &hello)?;
        let first = handshake.write(b"")?;
        let paired = Paired {
            room: link.room,
            computer: link.computer,
            keys,
            secret: Secret::generate()?,
        };
        let phone = Self {
            paired,
            stage: Some(Stage::Pairing(handshake, name.to_owned())),
            drawn: 0,
        };
        Ok((
            phone,
            vec![
                Frame::Hello(hello).to_bytes(),
                Frame::Handshake(first).to_bytes(),
            ],
        ))
    }

    /// A reconnection of `paired`; the messages that start it.
    ///
    /// # Errors
    ///
    /// Returns why no handshake could be made.
    pub fn reconnect(paired: Paired) -> Result<(Self, Vec<Vec<u8>>), Error> {
        let hello = Hello::Reconnecting(*paired.keys.public()).to_bytes();
        let mut handshake = Handshake::reconnecting(
            Side::Phone,
            &paired.keys,
            &paired.computer,
            &paired.secret,
            &hello,
        )?;
        let first = handshake.write(b"")?;
        let phone = Self {
            paired,
            stage: Some(Stage::Reconnecting(handshake)),
            drawn: 0,
        };
        Ok((
            phone,
            vec![
                Frame::Hello(hello).to_bytes(),
                Frame::Handshake(first).to_bytes(),
            ],
        ))
    }

    /// What the page keeps of this phone.
    #[must_use]
    pub const fn paired(&self) -> &Paired {
        &self.paired
    }

    /// Takes in `bytes`, the session's next message.
    ///
    /// # Errors
    ///
    /// Returns why the connection is dropped: a message that fails to open,
    /// a computer key other than the link's, or one out of turn. The phone
    /// takes nothing more after one; the page starts again.
    pub fn take(&mut self, bytes: &[u8]) -> Result<Vec<Heard>, PhoneError> {
        let frame = Frame::from_bytes(bytes).map_err(|_| PhoneError::Unexpected)?;
        if let Frame::Refused(refusal) = frame {
            return Ok(vec![Heard::Refused(refusal)]);
        }
        let stage = self.stage.take().ok_or(PhoneError::Unexpected)?;
        let (stage, heard) = match (stage, frame) {
            (Stage::Pairing(mut handshake, name), Frame::Handshake(message)) => {
                handshake.read(&message)?;
                let last = handshake.write(&introduction(&self.paired.secret, &name))?;
                let channel = handshake.finish()?.expecting(&self.paired.computer)?;
                let code = channel.code().to_string();
                let heard = vec![
                    Heard::Reply(Frame::Handshake(last).to_bytes()),
                    Heard::Code(code),
                ];
                (Stage::Asked(channel), heard)
            }
            (Stage::Reconnecting(mut handshake), Frame::Handshake(message)) => {
                handshake.read(&message)?;
                let channel = handshake.finish()?.expecting(&self.paired.computer)?;
                (Stage::Connected(channel), vec![Heard::Connected])
            }
            (Stage::Asked(mut channel), Frame::Sealed(message)) => {
                let mut heard = vec![Heard::Connected];
                heard.extend(opened(&mut channel, &message)?);
                (Stage::Connected(channel), heard)
            }
            (Stage::Connected(mut channel), Frame::Sealed(message)) => {
                let heard = opened(&mut channel, &message)?;
                (Stage::Connected(channel), heard)
            }
            _ => return Err(PhoneError::Unexpected),
        };
        self.stage = Some(stage);
        if let Some(number) = heard.iter().rev().find_map(|heard| match heard {
            Heard::Update(update) => Some(update.number),
            _ => None,
        }) {
            self.drawn = number;
        }
        Ok(heard)
    }

    /// `key` as the event to send, naming the last update this connection
    /// drew.
    #[must_use]
    pub const fn key(&self, key: Key) -> Event {
        Event::Key {
            key,
            seen: self.drawn,
        }
    }

    /// `event` sealed for the session as the message to send, once the
    /// phone has a channel: only its size while the desk is still asked
    /// about it, since the session takes nothing else before your yes.
    ///
    /// # Errors
    ///
    /// Returns why the channel couldn't seal it.
    pub fn send(&mut self, event: &Event) -> Option<Result<Vec<u8>, Error>> {
        let channel = match (self.stage.as_mut()?, event) {
            (Stage::Asked(channel), Event::Resize { .. }) | (Stage::Connected(channel), _) => {
                channel
            }
            (Stage::Asked(_) | Stage::Pairing(..) | Stage::Reconnecting(_), _) => return None,
        };
        Some(sealed(channel, &event.to_bytes()))
    }

    /// [`STILL_HERE`] sealed for the session as the message to send, once
    /// the phone is connected.
    ///
    /// # Errors
    ///
    /// Returns why the channel couldn't seal it.
    pub fn still_here(&mut self) -> Option<Result<Vec<u8>, Error>> {
        match self.stage.as_mut()? {
            Stage::Connected(channel) => Some(sealed(channel, &STILL_HERE)),
            _ => None,
        }
    }

    /// Whether the phone is connected: you said yes at the desk, or it
    /// reconnected.
    #[must_use]
    pub const fn connected(&self) -> bool {
        matches!(self.stage, Some(Stage::Connected(_)))
    }
}

/// `text` sealed on `channel`, as the frame to send it in.
fn sealed(channel: &mut Channel, text: &[u8]) -> Result<Vec<u8>, Error> {
    channel
        .seal(text)
        .map(|sealed| Frame::Sealed(sealed).to_bytes())
}

/// What the session's channel message `message` says: an update, its word
/// that a prompt was taken, or its word that it's ending the connection.
/// Anything else, as [`STILL_HERE`], is left unread.
fn opened(channel: &mut Channel, message: &[u8]) -> Result<Vec<Heard>, PhoneError> {
    let text = channel.open(message)?;
    Ok(Update::from_bytes(&text)
        .map(Heard::Update)
        .or_else(|_| Taken::from_bytes(&text).map(Heard::Taken))
        .or_else(|_| Closing::from_bytes(&text).map(Heard::Closing))
        .into_iter()
        .collect())
}

#[cfg(test)]
mod tests;

/// The text box's prompt on its way: what was sent, with its number, until
/// the session says it took it.
#[derive(Debug, Default)]
pub struct Outbox {
    sent: u64,
    sending: Option<(u64, String)>,
}

/// Why the text box's text isn't sent.
#[derive(Debug, PartialEq, Eq)]
pub enum Unsent {
    /// There's nothing in it.
    Blank,
    /// Another prompt hasn't been taken yet.
    Waiting,
    /// It's longer than one message on the channel carries.
    TooLong,
}

impl Outbox {
    /// `text` as the prompt to send, which is then on its way.
    ///
    /// # Errors
    ///
    /// Returns why it isn't sent.
    pub fn send(&mut self, text: &str) -> Result<Event, Unsent> {
        if text.trim().is_empty() {
            return Err(Unsent::Blank);
        }
        if self.sending.is_some() {
            return Err(Unsent::Waiting);
        }
        let prompt = Event::Prompt {
            number: self.sent + 1,
            text: text.to_owned(),
        };
        if prompt.to_bytes().len() > LONGEST_TEXT {
            return Err(Unsent::TooLong);
        }
        self.sent += 1;
        self.sending = Some((self.sent, text.to_owned()));
        Ok(prompt)
    }

    /// The session took prompt `taken`; whether the text box, holding
    /// `shown`, is cleared: only while it still holds what was sent.
    pub fn taken(&mut self, taken: Taken, shown: &str) -> bool {
        match self.sending.take() {
            Some((number, text)) if number == taken.0 => text == shown,
            other => {
                self.sending = other;
                false
            }
        }
    }

    /// The connection dropped; whether a prompt was on its way, which is
    /// then not confirmed and never sent again by itself.
    pub fn dropped(&mut self) -> bool {
        self.sending.take().is_some()
    }
}
