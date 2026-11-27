//! `/remote`: turning the phone remote on, with the relay's line the first
//! time, and its panel while it's on.

use super::{App, Picking};
use crate::picker::Picker;
use crate::remote::{Remote, RemoteState};

/// What `/remote` says once the relay has refused this computer.
const REFUSED: &str = "The relay refused this computer. Paste its line again after /remote.";

/// What `/remote` says where the program runs no remote.
const UNAVAILABLE: &str = "Remote needs a configuration folder to keep its settings in.";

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
    /// relay's line again; while remote is on it opens its panel.
    pub(super) fn remote_command(&mut self, line: &str) {
        let Some(remote) = self.remote.as_mut() else {
            self.transcript.notice(&[UNAVAILABLE]);
            return;
        };
        let state = remote.state();
        if line.is_empty() {
            match state {
                RemoteState::Off | RemoteState::Moved => {}
                RemoteState::Refused => {
                    self.transcript.notice(&[REFUSED]);
                    return;
                }
                RemoteState::Connecting | RemoteState::Connected | RemoteState::Unreachable => {
                    self.picker = Picker::new("Remote:", vec!["Turn off".to_owned()], 0)
                        .map(|picker| (picker, Picking::Remote));
                    return;
                }
            }
        }
        if let Err(why) = remote.turn_on((!line.is_empty()).then_some(line)) {
            self.transcript.notice(&[&why]);
        }
        self.refresh_remote();
    }

    /// The panel's choice at `index`: turning remote off.
    pub(super) fn choose_remote(&mut self, index: usize) {
        if let (0, Some(remote)) = (index, self.remote.as_mut()) {
            remote.turn_off();
            self.refresh_remote();
        }
    }

    /// Takes in what remote is doing, and says whether that changed.
    pub(crate) fn refresh_remote(&mut self) -> bool {
        let state = self
            .remote
            .as_ref()
            .map_or(RemoteState::Off, |remote| remote.state());
        let changed = self.status.remote != state;
        self.status.remote = state;
        changed
    }
}
