//! `/doctor`: doctor's report inside the session, made on a thread of its
//! own so the screen keeps drawing while endpoints are asked, and shown as
//! one note once it arrives.

use std::sync::mpsc::{Receiver, TryRecvError};

use super::App;

/// What shows when the report's thread ends without sending it.
const STOPPED: &str = "Doctor stopped before it finished.";

impl App {
    /// The interface with `doctor` as what starts the report `/doctor`
    /// shows, giving back where its lines, already redacted, arrive.
    #[must_use]
    pub fn with_doctor(mut self, doctor: impl Fn() -> Receiver<Vec<String>> + 'static) -> Self {
        self.doctor = Some(Box::new(doctor));
        self
    }

    /// `/doctor`: starts the report, unless one is on its way.
    pub(super) fn doctor_command(&mut self) {
        if self.checking.is_some() {
            self.transcript
                .notice(&["Doctor is still checking; its report comes here."]);
            return;
        }
        let Some(doctor) = &self.doctor else {
            return;
        };
        self.checking = Some(doctor());
        self.transcript.notice(&["Checking…"]);
    }

    /// Shows the report once it has arrived, or says the thread making it
    /// stopped without one; whether either happened.
    pub(crate) fn refresh_doctor(&mut self) -> bool {
        let Some(checking) = &self.checking else {
            return false;
        };
        let lines = match checking.try_recv() {
            Ok(lines) => lines,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => vec![STOPPED.to_owned()],
        };
        self.checking = None;
        // The report redacts the keys it read; the session's redactor holds
        // the rest, such as an MCP server's token.
        let lines: Vec<_> = lines
            .iter()
            .map(|line| self.redactor.redact(line))
            .collect();
        self.transcript.notice(&lines);
        true
    }
}
