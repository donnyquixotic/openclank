//! `/doctor`: doctor's report inside the session, made on a thread of its
//! own so the screen keeps drawing while endpoints are asked, and shown as
//! one note once it arrives.

use std::sync::mpsc::Receiver;

use super::App;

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

    /// Shows the report once it has arrived; whether it did. The thread
    /// that makes it always sends, since a panic ends the program.
    pub(crate) fn refresh_doctor(&mut self) -> bool {
        let Some(Ok(lines)) = self.checking.as_ref().map(Receiver::try_recv) else {
            return false;
        };
        self.checking = None;
        self.transcript.notice(&lines);
        true
    }
}
