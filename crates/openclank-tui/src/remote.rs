//! The phone remote as the interface sees it: what `/remote` asks the
//! program to do, what the status line shows of it, and the connected
//! phone's own screen, which the interface draws and remote sends.

use openclank_noise::{Event, Update};

/// The phone remote, which the program runs.
pub trait Remote {
    /// Turns remote on with `line`, the relay's line pasted into `/remote`,
    /// or with the settings kept from an earlier one.
    ///
    /// # Errors
    ///
    /// Returns why it can't be, as the transcript says it: no line yet, a
    /// line that isn't one, or settings that can't be kept.
    fn turn_on(&mut self, line: Option<&str>) -> Result<(), String>;

    /// Turns remote off: the relay is left, and a relay this computer ran
    /// for it stops.
    fn turn_off(&mut self);

    /// What remote is doing now.
    fn state(&self) -> RemoteState;

    /// Asks for a new link that pairs a phone, which [`Remote::offered`]
    /// gives once the relay has answered the attempt to join it, followed by
    /// anything this computer finds about reaching it.
    ///
    /// # Errors
    ///
    /// Returns why there'll be none: remote is off.
    fn offer(&mut self) -> Result<(), String>;

    /// What [`Remote::offer`] has made since the last call, in order.
    fn offered(&mut self) -> Option<Offered>;

    /// The phone that has paired and waits for your answer at the desk.
    fn asking(&self) -> Option<Asking>;

    /// Your answer to `asking`, the phone the desk showed: yes pairs that
    /// phone alone, and nothing happens once remote asks about another or
    /// none.
    fn answer(&mut self, asking: &Asking, yes: bool);

    /// Why the last phone you said yes to wasn't paired, until one is.
    fn problem(&self) -> Option<String>;

    /// The paired phones' names.
    ///
    /// # Errors
    ///
    /// Returns why the list can't be read.
    fn phones(&self) -> Result<Vec<String>, String>;

    /// Forgets the phone named `phone`, which is cut off if it's connected.
    ///
    /// # Errors
    ///
    /// Returns why the list can't be changed.
    fn forget(&mut self, phone: &str) -> Result<(), String>;

    /// The connected phone's screen, once its page has said its size.
    fn phone(&self) -> Option<PhoneScreen>;

    /// Sends `update` of the phone's screen to the phone attached as
    /// `attachment`, numbered after the last update sent on that
    /// connection, and returns its number; once another phone or none is
    /// attached, it's dropped.
    fn show(&mut self, attachment: u64, update: Update) -> u64;

    /// What the connected phone sent since the last call, each event with
    /// the attachment it came from; its size is [`Remote::phone`]'s.
    fn events(&mut self) -> Vec<(u64, Event)>;

    /// Tells the phone attached as `attachment` that its prompt `number`
    /// was taken, so its page clears the text box.
    fn confirm(&mut self, attachment: u64, number: u64);
}

/// What asking for a QR code makes, in the order the transcript says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offered {
    /// A link that pairs a phone, which the QR code holds: good for five
    /// minutes and one phone, in place of the one before. It's the page's
    /// address, with what pairs after its `#`.
    Link(String),
    /// Why no link could be made, or why this computer couldn't reach the
    /// relay or open the link's page, and what to do about it; the phone
    /// may still reach it.
    Said(String),
}

/// The connected phone's screen, as its page reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhoneScreen {
    /// Which connection of a phone this is: each one is drawn anew, whole.
    pub attachment: u64,
    /// In columns, from 20, since remote holds a page's size between
    /// 20 × 8 and 500 × 300.
    pub width: u16,
    /// In rows, from 8.
    pub height: u16,
}

/// A phone that has paired, waiting for the desk to confirm it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asking {
    /// What the phone calls itself: one line, no control characters.
    pub phone: String,
    /// The four digits both screens show.
    pub code: String,
    /// The phone's public key, which a yes pairs.
    pub key: [u8; 32],
}

/// What remote is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RemoteState {
    /// Remote is off: no connection is made.
    #[default]
    Off,
    /// Opening the connection to the relay.
    Connecting,
    /// Joined to the relay, waiting for a phone.
    Connected,
    /// A paired phone is connected.
    Attached,
    /// The relay can't be reached; it's tried again.
    Unreachable,
    /// The relay refused this computer's token.
    Refused,
    /// Another session on this computer took remote over.
    Moved,
}

impl RemoteState {
    /// What the status line says; `None` while remote is off.
    pub(crate) const fn shown(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Connecting => Some("remote connecting"),
            Self::Connected => Some("remote"),
            Self::Attached => Some("remote, phone connected"),
            Self::Unreachable => Some("Remote: can't reach the relay"),
            Self::Refused => Some("Remote: the relay refused this computer"),
            Self::Moved => Some("Remote moved to another session"),
        }
    }
}
