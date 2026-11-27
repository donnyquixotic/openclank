//! The phone remote as the interface sees it: what `/remote` asks the
//! program to do, and what the status line shows of it.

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
            Self::Unreachable => Some("Remote: can't reach the relay"),
            Self::Refused => Some("Remote: the relay refused this computer"),
            Self::Moved => Some("Remote moved to another session"),
        }
    }
}
