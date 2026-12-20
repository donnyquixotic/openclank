//! `/remote`: turning the phone remote on, with the relay's line the first
//! time, which shows the QR code that pairs a phone; its panel once it's on,
//! with the code again, the paired phones to forget, and turning it off;
//! the desk's question when a phone has paired, above anything else open;
//! and what the connected phone's screen is drawn at and sent to.

use openclank_noise::{Event, Update};
use ratatui::crossterm::event::KeyCode;

use super::{App, Open, Picking};
use crate::picker::{Picked, Picker};
use crate::qr;
use crate::remote::{Offered, PhoneScreen, Remote, RemoteState};
use crate::row::Row;

/// What `/remote` says once the relay has refused this computer.
const REFUSED: &str = "The relay refused this computer. Paste its line again after /remote.";

/// What `/remote` says where the program runs no remote.
const UNAVAILABLE: &str = "Remote needs a configuration folder to keep its settings in.";

/// How long the QR code is good for, under it.
const GOOD_FOR: &str = "It's good for five minutes and one phone; /remote makes another.";

impl App {
    /// The interface with `remote`, which `/remote` turns on and off; what
    /// its phone sent before is dropped.
    #[must_use]
    pub fn with_remote(mut self, mut remote: Box<dyn Remote>) -> Self {
        // What a phone sent while no session read it, during `/setup` say,
        // isn't this session's.
        remote.events();
        self.remote = Some(remote);
        self.refresh_remote();
        self
    }

    /// Turns remote on as the session starts, as `--remote` asks.
    pub fn start_remote(&mut self) {
        self.remote_command("");
    }

    /// `/remote`, with `line`, the relay's, typed after it or empty. A line
    /// turns remote on with it. Alone, `/remote` turns remote on, or takes it
    /// back from the session it moved to; after a refusal it asks for the
    /// relay's line again. Turning it on asks for the QR code, which shows
    /// once remote has it; `/remote` alone while it's on asks for the code
    /// and opens the panel.
    pub(super) fn remote_command(&mut self, line: &str) {
        let Some(remote) = self.remote.as_mut() else {
            self.transcript.notice(&[UNAVAILABLE]);
            return;
        };
        let on = match remote.state() {
            RemoteState::Refused if line.is_empty() => {
                self.transcript.notice(&[REFUSED]);
                return;
            }
            RemoteState::Off | RemoteState::Moved | RemoteState::Refused => false,
            RemoteState::Connecting
            | RemoteState::Connected
            | RemoteState::Attached
            | RemoteState::Unreachable => line.is_empty(),
        };
        if !on && let Err(why) = remote.turn_on((!line.is_empty()).then_some(line)) {
            self.transcript.notice(&[&why]);
            self.refresh_remote();
            return;
        }
        if let Err(why) = remote.offer() {
            self.transcript.notice(&[&why]);
        }
        self.refresh_remote();
        if on {
            self.open_remote();
        }
    }

    /// Shows what asking for a QR code has made since the last look: the
    /// code, with how long it's good for, and why the phone may not reach
    /// its page; says whether there was any.
    fn show_code(&mut self) -> bool {
        let mut shown = false;
        while let Some(offered) = self.remote.as_mut().and_then(|remote| remote.offered()) {
            match offered {
                Offered::Link(link) => {
                    let mut rows = qr::rows(&link);
                    rows.push(Row::plain(GOOD_FOR));
                    self.transcript.show(rows);
                }
                Offered::Said(said) => self.transcript.notice(&[said]),
            }
            shown = true;
        }
        shown
    }

    /// Opens the panel: keeping remote on, chosen to start with, each
    /// paired phone to forget, and turning it off.
    fn open_remote(&mut self) {
        let Some(remote) = self.remote.as_ref() else {
            return;
        };
        self.remote_phones = remote.phones().unwrap_or_else(|why| {
            self.transcript.notice(&[&why]);
            Vec::new()
        });
        let items = std::iter::once("Keep remote on".to_owned())
            .chain(
                self.remote_phones
                    .iter()
                    .map(|phone| format!("Forget {phone}")),
            )
            .chain(std::iter::once("Turn off".to_owned()))
            .collect();
        let heading = remote.problem().unwrap_or_else(|| "Remote:".to_owned());
        self.picker =
            Picker::new(&heading, items, 0).map(|picker| Open::Picker(picker, Picking::Remote));
    }

    /// The panel's choice at `index`: keeping remote on, forgetting the
    /// phone listed there, or turning remote off.
    pub(super) fn choose_remote(&mut self, index: usize) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        let Some(at) = index.checked_sub(1) else {
            return;
        };
        match self.remote_phones.get(at) {
            Some(phone) => {
                let said = match remote.forget(phone) {
                    Ok(()) => format!("Forgot {phone}; it can't connect until it pairs again."),
                    Err(why) => why,
                };
                self.transcript.notice(&[said]);
            }
            None => remote.turn_off(),
        }
        self.refresh_remote();
    }

    /// Takes `code` into the pairing question, if one is open: choosing
    /// answers it, and closing it is a no. Says whether it took the key.
    pub(super) fn pairing_key(&mut self, code: KeyCode) -> bool {
        let Some((picker, _)) = &mut self.pairing else {
            return false;
        };
        match picker.key(code) {
            Picked::Open => {}
            Picked::Closed => self.answer_pairing(false),
            Picked::Chosen(index) => self.answer_pairing(index == 0),
        }
        true
    }

    /// Your answer to the phone remote asks about: the one the question
    /// was drawn for, never one remote has come to ask about since.
    pub(super) fn answer_pairing(&mut self, yes: bool) {
        if let (Some(remote), Some((_, asked))) = (self.remote.as_mut(), self.pairing.take()) {
            remote.answer(&asked, yes);
            self.remote_answered = Some(asked);
        }
    }

    /// Takes in what remote is doing, why a phone wasn't paired, and the QR
    /// code it has made, asking at once whether to pair a phone that has
    /// paired, above anything else open, and says whether that changed.
    pub(crate) fn refresh_remote(&mut self) -> bool {
        let shown = self.show_code();
        let (state, asking, problem) = self
            .remote
            .as_ref()
            .map_or((RemoteState::Off, None, None), |remote| {
                (remote.state(), remote.asking(), remote.problem())
            });
        let mut changed =
            shown || self.status.remote != state || self.status.remote_problem != problem;
        self.status.remote = state;
        self.status.remote_problem = problem;
        if self
            .pairing
            .as_ref()
            .is_some_and(|(_, asked)| asking.as_ref() != Some(asked))
        {
            // The question was answered, or the phone went, meanwhile.
            self.pairing = None;
            changed = true;
        }
        if asking.is_none() {
            // Remote has taken the answer in.
            self.remote_answered = None;
        }
        if self.pairing.is_none()
            && asking != self.remote_answered
            && let Some(asking) = asking
        {
            let heading = format!(
                "Pair the phone \"{}\"? Pair it only if it shows {}.",
                asking.phone, asking.code
            );
            let items = vec!["Pair it".to_owned(), "Don't pair it".to_owned()];
            // It starts on no, so Enter pressed for something else as it
            // appears pairs nobody.
            self.pairing = Picker::new(&heading, items, 1).map(|picker| (picker, asking));
            // A key already on its way answers no question it wasn't shown.
            self.pairings += 1;
            changed = true;
        }
        changed
    }

    /// The connected phone's screen, once its page has said its size.
    pub(crate) fn phone(&self) -> Option<PhoneScreen> {
        self.remote.as_ref().and_then(|remote| remote.phone())
    }

    /// Sends `update` of the phone's screen to the phone attached as
    /// `attachment`, and returns the number remote gave it.
    pub(crate) fn show_phone(&mut self, attachment: u64, update: Update) -> u64 {
        self.remote
            .as_mut()
            .map_or(0, |remote| remote.show(attachment, update))
    }

    /// What the connected phone sent since the last look.
    pub(crate) fn phone_events(&mut self) -> Vec<(u64, Event)> {
        self.remote
            .as_mut()
            .map_or_else(Vec::new, |remote| remote.events())
    }

    /// Tells the phone attached as `attachment` that its prompt `number`
    /// was taken.
    pub(crate) fn confirm_phone(&mut self, attachment: u64, number: u64) {
        if let Some(remote) = self.remote.as_mut() {
            remote.confirm(attachment, number);
        }
    }
}
