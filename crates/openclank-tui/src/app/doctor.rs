//! `/doctor`: doctor's report inside the session, made on a thread of its
//! own so the screen keeps drawing while endpoints are asked, and shown as
//! one block once it arrives, its status words coloured. Until then a "Checking" line whose dots move
//! shows below the conversation; Esc drops the report, and one that hasn't
//! arrived by [`DEADLINE`] is given up on, so the line always ends.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ratatui::style::{Modifier, Style};

use super::App;
use crate::row::Row;
use crate::theme::{self, Role};

/// What shows when the report's thread ends without sending it.
const STOPPED: &str = "Doctor stopped before it finished.";

/// How long the report has: each endpoint has 3 seconds to answer, one
/// after another.
pub(crate) const DEADLINE: Duration = Duration::from_secs(20);

/// The report `/doctor` waits for, and since when.
pub(super) struct Checking {
    lines: Receiver<Vec<String>>,
    since: Instant,
}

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
            return;
        }
        let Some(doctor) = &self.doctor else {
            return;
        };
        self.checking = Some(Checking {
            lines: doctor(),
            since: Instant::now(),
        });
    }

    /// Shows the report once it has arrived, or says the thread making it
    /// stopped without one or that it didn't arrive by `now`'s deadline;
    /// whether any of these happened.
    pub(crate) fn refresh_doctor(&mut self, now: Instant) -> bool {
        let Some(checking) = &self.checking else {
            return false;
        };
        let arrived = checking.lines.try_recv();
        let waited = now.saturating_duration_since(checking.since);
        if arrived == Err(TryRecvError::Empty) && waited < DEADLINE {
            return false;
        }
        self.checking = None;
        match arrived {
            // The report redacts the keys it read; the session's redactor
            // holds the rest, such as an MCP server's token.
            Ok(lines) => self.transcript.show(
                lines
                    .iter()
                    .map(|line| report_row(&self.redactor.redact(line)))
                    .collect(),
            ),
            Err(TryRecvError::Empty) => self
                .transcript
                .notice(&[format!("Doctor didn't finish in {} s.", DEADLINE.as_secs())]),
            Err(TryRecvError::Disconnected) => self.transcript.notice(&[STOPPED]),
        }
        true
    }

    /// The line that shows at `now` while the report is on its way, after
    /// a blank row: one to three dots, a step a second.
    pub(super) fn doctor_rows(&self, now: Instant) -> Option<Vec<Row>> {
        let seconds = now.saturating_duration_since(self.checking.as_ref()?.since);
        let dots = ".".repeat(usize::try_from(seconds.as_secs() % 3).unwrap_or(0) + 1);
        let mut line = Row::default();
        line.push(
            &format!("Checking{dots:<3} esc to stop"),
            theme::style(Role::Dim),
        );
        Some(vec![Row::default(), line])
    }

    /// When the report was asked for, while it's on its way.
    pub(super) fn doctor_since(&self) -> Option<Instant> {
        self.checking.as_ref().map(|checking| checking.since)
    }
}

/// A line of the report: a check, drawn as the status it starts with says,
/// or the last line, which starts with how many checks failed, if any did.
fn report_row(line: &str) -> Row {
    let (first, rest) = line.split_at(line.find(' ').unwrap_or(line.len()));
    let plain = Style::new();
    let failed = theme::style(Role::Failed);
    let loud = failed.add_modifier(Modifier::BOLD);
    let (first_style, rest_style) = match first {
        "ok" => (theme::style(Role::Finished), plain),
        "note" => (theme::style(Role::Dim), plain),
        "fail" => (loud, failed),
        count if count.parse::<usize>().is_ok() => (loud, loud),
        _ => (plain, plain),
    };
    let mut row = Row::default();
    row.push(first, first_style);
    row.push(rest, rest_style);
    row
}
