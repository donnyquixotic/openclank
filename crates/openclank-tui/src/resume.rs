//! `/resume`'s list: this folder's other sessions, last used first, which
//! what you type narrows by your first or last message, and the last
//! message of the one selected.

use std::io;
use std::time::{Duration, SystemTime};

use openclank_core::record::{SessionId, timestamp};
use openclank_core::redact::Redactor;
use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use crate::command::as_typed;
use crate::picker::Picked;
use crate::row::Row;
use crate::{mark, screen};

/// The most sessions shown at once.
const SHOWN: usize = 10;

/// The narrowest list whose heading and last message say it in full.
const FULL_WIDTH: u16 = 60;

/// A session `/resume` can open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resumable {
    /// What `--resume` takes, too.
    pub id: SessionId,
    /// When its file was last written, where the system says.
    pub used: Option<SystemTime>,
    /// Your first message in it.
    pub first: String,
    /// The last thing you typed in it, when it can be read.
    pub last: Option<String>,
    /// Whether it is a fork, which `first` begins after its point.
    pub fork: bool,
}

/// This folder's other sessions, read each time `/resume` needs them.
pub trait Sessions {
    /// The sessions, last used first.
    ///
    /// # Errors
    ///
    /// Returns why they can't be read.
    fn list(&self) -> io::Result<Vec<Resumable>>;

    /// Whether another process holds the session `id`.
    fn held(&self, id: SessionId) -> bool;

    /// Whether another process asked for the session open here since it
    /// opened.
    fn claimed(&self) -> bool;
}

/// The open list. Each session keeps its number, from 1, while the filter
/// narrows the list.
pub(crate) struct ResumeList {
    sessions: Vec<Resumable>,
    filter: String,
    /// The numbers, less one, of the sessions the filter matches.
    matching: Vec<usize>,
    /// Among `matching`.
    selected: usize,
}

impl ResumeList {
    /// The list of `sessions`; `None` when there are none.
    pub(crate) fn new(sessions: Vec<Resumable>) -> Option<Self> {
        (!sessions.is_empty()).then(|| Self {
            matching: (0..sessions.len()).collect(),
            sessions,
            filter: String::new(),
            selected: 0,
        })
    }

    /// Moves, filters, picks a session by its index or closes.
    pub(crate) fn key(&mut self, code: KeyCode) -> Picked {
        match code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.matching.len().saturating_sub(1));
            }
            KeyCode::Enter => {
                if let Some(&index) = self.matching.get(self.selected) {
                    return Picked::Chosen(index);
                }
            }
            KeyCode::Esc => return Picked::Closed,
            KeyCode::Backspace => {
                self.filter.pop();
                self.narrow();
            }
            KeyCode::Char(typed) => self.filter_more(&typed.to_string()),
            _ => {}
        }
        Picked::Open
    }

    /// Adds `text`, typed or pasted, to the filter.
    pub(crate) fn filter_more(&mut self, text: &str) {
        self.filter.push_str(text);
        self.narrow();
    }

    /// Matches the filter anywhere in a first or last message, ignoring
    /// case, and selects the first match.
    fn narrow(&mut self) {
        let filter = self.filter.to_lowercase();
        let matches = |text: &str| as_typed(text).to_lowercase().contains(&filter);
        self.matching = (0..self.sessions.len())
            .filter(|&index| {
                let session = &self.sessions[index];
                matches(&session.first) || session.last.as_deref().is_some_and(matches)
            })
            .collect();
        self.selected = 0;
    }

    /// The heading, the filter with `redactor`'s keys hidden, the sessions
    /// around the selection, the selected one's last message and the keys, each in one line of
    /// `width`, with where among them the selection is.
    pub(crate) fn rows(
        &self,
        width: u16,
        now: SystemTime,
        redactor: &Redactor,
    ) -> (Vec<Row>, Option<usize>) {
        let full = width >= FULL_WIDTH;
        let heading = if full {
            "Resume a session, last used first"
        } else {
            "Resume a session"
        };
        let heading = if self.filter.is_empty() {
            heading.to_owned()
        } else {
            let (shown, total) = (self.matching.len(), self.sessions.len());
            format!("{heading}{}{shown} of {total} match", mark::separator())
        };
        let mut rows = vec![
            Row::plain(&heading),
            Row::plain(&format!("Filter: {}", redactor.redact(&self.filter))),
        ];
        let first = self
            .selected
            .saturating_sub(SHOWN / 2)
            .min(self.matching.len().saturating_sub(SHOWN));
        let number_width = self.sessions.len().to_string().len();
        let mut selected = None;
        for (at, &index) in self.matching.iter().enumerate().skip(first).take(SHOWN) {
            let session = &self.sessions[index];
            let (selector, style) = if at == self.selected {
                selected = Some(rows.len());
                (mark::selector(), Style::new().add_modifier(Modifier::BOLD))
            } else {
                ("  ", Style::new())
            };
            let age = session.used.map_or_else(String::new, |used| age(used, now));
            let fork = if session.fork {
                format!("fork{}", mark::separator())
            } else {
                String::new()
            };
            let label = format!("{fork}{}", first_line(&session.first));
            let line = format!("{selector}{:>number_width$}  {age:<7}  {label}", index + 1);
            let mut row = Row::default();
            row.push(&screen::cut(&line, width), style);
            rows.push(row);
        }
        if self.matching.is_empty() {
            rows.push(Row::plain("No session matches"));
        }
        let last = self
            .matching
            .get(self.selected)
            .and_then(|&index| self.sessions[index].last.as_deref());
        if let Some(last) = last {
            let label = if full { "Last message" } else { "Last" };
            rows.push(Row::plain(&screen::cut(
                &format!("{label}: {}", first_line(last)),
                width,
            )));
        }
        let sep = mark::separator();
        rows.push(Row::plain(&format!(
            "{} move{sep}Enter resume{sep}Esc close",
            mark::arrows()
        )));
        (rows, selected)
    }
}

/// The first line of `text` as you typed it.
fn first_line(text: &str) -> String {
    as_typed(text).lines().next().unwrap_or_default().to_owned()
}

/// How long before `now` the time `used` was: in minutes, hours or days,
/// then, after a week, its date.
fn age(used: SystemTime, now: SystemTime) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let minutes = now.duration_since(used).unwrap_or(Duration::ZERO).as_secs() / 60;
    match minutes {
        0..60 => format!("{minutes}m ago"),
        60..1440 => format!("{}h ago", minutes / 60),
        1440..10_080 => format!("{}d ago", minutes / 1440),
        _ => {
            let date = timestamp(used);
            let month = date
                .get(5..7)
                .and_then(|month| month.parse::<usize>().ok())
                .and_then(|month| MONTHS.get(month.checked_sub(1)?));
            let day = date.get(8..10).unwrap_or_default().trim_start_matches('0');
            format!("{day} {}", month.unwrap_or(&""))
        }
    }
}
