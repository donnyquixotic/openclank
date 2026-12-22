//! What you type to narrow a list that grows with your data, and the
//! entries it matches: `/resume`'s sessions, and the lists of models and
//! messages that filter the same way.

use openclank_core::redact::Redactor;
use ratatui::crossterm::event::KeyCode;

use crate::row::Row;
use crate::{mark, screen};

/// The text typed and the entries it matches.
pub(crate) struct Filter {
    typed: String,
    /// The indices of the entries that match, in the list's order.
    matching: Vec<usize>,
}

/// What a key did to a filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edit {
    /// The filter changed, so the list narrows again.
    Changed,
    /// Esc with nothing typed, which closes the list.
    Close,
    /// A key the filter doesn't take, or Backspace with nothing typed.
    Unchanged,
}

impl Filter {
    /// Nothing typed over `count` entries, all of which match.
    pub(crate) fn new(count: usize) -> Self {
        Self {
            typed: String::new(),
            matching: (0..count).collect(),
        }
    }

    /// What is typed.
    pub(crate) fn typed(&self) -> &str {
        &self.typed
    }

    /// The indices of the entries that match, in the list's order.
    pub(crate) fn matching(&self) -> &[usize] {
        &self.matching
    }

    /// What `code` does: a character adds to the filter, Backspace takes
    /// its last off, and Esc clears it, or closes the list when it is
    /// empty.
    pub(crate) fn key(&mut self, code: KeyCode) -> Edit {
        match code {
            KeyCode::Char(typed) => self.typed.push(typed),
            KeyCode::Backspace if self.typed.pop().is_some() => {}
            KeyCode::Esc if self.typed.is_empty() => return Edit::Close,
            KeyCode::Esc => self.typed.clear(),
            _ => return Edit::Unchanged,
        }
        Edit::Changed
    }

    /// Adds `text`, typed or pasted, leaving out control characters such
    /// as a pasted line's end.
    pub(crate) fn push(&mut self, text: &str) {
        self.typed
            .extend(text.chars().filter(|typed| !typed.is_control()));
    }

    /// Keeps the entries, of `count`, that `matches` finds the filter in;
    /// it gets an entry's index and the filter in lower case.
    pub(crate) fn narrow(&mut self, count: usize, matches: impl Fn(usize, &str) -> bool) {
        let filter = self.typed.to_lowercase();
        self.matching = (0..count)
            .filter(|&index| matches(index, &filter))
            .collect();
    }

    /// How many of `total` entries match, after a separator, while
    /// something is typed; empty otherwise.
    pub(crate) fn count(&self, total: usize) -> String {
        if self.typed.is_empty() {
            return String::new();
        }
        let sep = mark::separator();
        format!("{sep}{} of {total} match", self.matching.len())
    }

    /// The row that shows what is typed, with `redactor`'s keys hidden,
    /// cut to `width`.
    pub(crate) fn row(&self, redactor: &Redactor, width: u16) -> Row {
        let shown = format!("Filter: {}", redactor.redact(&self.typed));
        Row::plain(&screen::cut(&shown, width))
    }
}

/// Whether `text` holds `filter`, which is in lower case, ignoring case.
pub(crate) fn holds(text: &str, filter: &str) -> bool {
    text.to_lowercase().contains(filter)
}
