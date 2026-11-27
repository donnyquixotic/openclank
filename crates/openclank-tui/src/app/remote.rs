//! `/remote`: turning the phone remote on, with the relay's line the first
//! time; its panel, with the QR code that pairs a phone, the paired phones
//! to forget, and turning it off; and the desk's question when a phone has
//! paired; and what the connected phone's screen is drawn at and sent to.

use openclank_noise::{Event, Update};

use super::{App, Picking};
use crate::picker::Picker;
use crate::qr;
use crate::remote::{PhoneScreen, Remote, RemoteState};
use crate::row::Row;

/// What `/remote` says once the relay has refused this computer.
const REFUSED: &str = "The relay refused this computer. Paste its line again after /remote.";

/// What `/remote` says where the program runs no remote.
const UNAVAILABLE: &str = "Remote needs a configuration folder to keep its settings in.";

/// How long the QR code is good for, under it.
const GOOD_FOR: &str = "It's good for five minutes and one phone; /remote makes another.";

impl App {
    /// The interface with `remote`, which `/remote` turns on and off.
    #[must_use]
    pub fn with_remote(mut self, remote: Box<dyn Remote>) -> Self {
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
    /// relay's line again. Once remote is on, it shows the panel.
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
        self.refresh_remote();
        self.open_remote();
    }

    /// Shows a new QR code, then the panel: "Turn off", and each paired
    /// phone to forget.
    fn open_remote(&mut self) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        match remote.offer() {
            Ok(link) => {
                let mut rows = qr::rows(&link);
                rows.push(Row::plain(GOOD_FOR));
                self.transcript.show(rows);
            }
            Err(why) => self.transcript.notice(&[&why]),
        }
        self.remote_phones = remote.phones().unwrap_or_else(|why| {
            self.transcript.notice(&[&why]);
            Vec::new()
        });
        let items = std::iter::once("Turn off".to_owned())
            .chain(
                self.remote_phones
                    .iter()
                    .map(|phone| format!("Forget {phone}")),
            )
            .collect();
        let heading = remote.problem().unwrap_or_else(|| "Remote:".to_owned());
        self.picker = Picker::new(&heading, items, 0).map(|picker| (picker, Picking::Remote));
    }

    /// The panel's choice at `index`: turning remote off, or forgetting
    /// the phone listed there.
    pub(super) fn choose_remote(&mut self, index: usize) {
        let Some(remote) = self.remote.as_mut() else {
            return;
        };
        match index.checked_sub(1) {
            None => remote.turn_off(),
            Some(phone) => {
                let Some(phone) = self.remote_phones.get(phone) else {
                    return;
                };
                let said = match remote.forget(phone) {
                    Ok(()) => format!("Forgot {phone}; it can't connect until it pairs again."),
                    Err(why) => why,
                };
                self.transcript.notice(&[said]);
            }
        }
        self.refresh_remote();
    }

    /// Your answer to the phone remote asks about.
    pub(super) fn answer_pairing(&mut self, yes: bool) {
        // The question the list was drawn from, never the one remote has
        // come to ask since.
        if let (Some(remote), Some(asked)) = (self.remote.as_mut(), &self.remote_asked) {
            remote.answer(asked, yes);
            self.remote_answered.clone_from(&self.remote_asked);
        }
    }

    /// Takes in what remote is doing, and why a phone wasn't paired, asking
    /// whether to pair a phone that has paired once no other list is open,
    /// and says whether that changed.
    pub(crate) fn refresh_remote(&mut self) -> bool {
        let (state, asking, problem) = self
            .remote
            .as_ref()
            .map_or((RemoteState::Off, None, None), |remote| {
                (remote.state(), remote.asking(), remote.problem())
            });
        let mut changed = self.status.remote != state || self.status.remote_problem != problem;
        self.status.remote = state;
        self.status.remote_problem = problem;
        let showing = matches!(self.picker, Some((_, Picking::Pair)));
        if showing && asking != self.remote_asked {
            // The question was answered, or the phone went, meanwhile.
            self.picker = None;
            changed = true;
        }
        if asking.is_none() {
            // Remote has taken the answer in.
            self.remote_answered = None;
        }
        // A question another list took the place of comes back once it's
        // closed, until it's answered.
        if self.picker.is_none()
            && asking != self.remote_answered
            && let Some(asking) = asking
        {
            let heading = format!(
                "Pair the phone \"{}\"? Pair it only if it shows {}.",
                asking.phone, asking.code
            );
            let items = vec!["Pair it".to_owned(), "Don't pair it".to_owned()];
            self.picker = Picker::new(&heading, items, 0).map(|picker| (picker, Picking::Pair));
            // A key already on its way answers no question it wasn't shown.
            self.confirmations += 1;
            self.remote_asked = Some(asking);
            changed = true;
        }
        changed
    }

    /// The connected phone's screen, once its page has said its size.
    pub(crate) fn phone(&self) -> Option<PhoneScreen> {
        self.remote.as_ref().and_then(|remote| remote.phone())
    }

    /// Sends `update` of the phone's screen to the phone attached as
    /// `attachment`.
    pub(crate) fn show_phone(&mut self, attachment: u64, update: Update) {
        if let Some(remote) = self.remote.as_mut() {
            remote.show(attachment, update);
        }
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
