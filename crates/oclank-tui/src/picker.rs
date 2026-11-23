//! A list to pick one item from: the arrows move the selection, Enter
//! picks it, and Esc closes the list. A long list shows the part around
//! the selection.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use crate::mark;
use crate::row::Row;

/// The most items shown at once.
const SHOWN: usize = 10;

/// One open list.
pub(crate) struct Picker {
    heading: String,
    /// Never empty.
    items: Vec<String>,
    selected: usize,
    /// The item in force, such as the current model, marked ●.
    current: Option<usize>,
    /// How the keys work, in place of picking with Enter.
    keys: Option<String>,
}

/// What a key did to the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picked {
    /// The list stays open.
    Open,
    /// Enter picked the item at this index.
    Chosen(usize),
    /// Esc closed the list.
    Closed,
}

impl Picker {
    /// The list of `items` under `heading`, with `selected` chosen first;
    /// `None` when there is nothing to pick.
    pub(crate) fn new(heading: &str, items: Vec<String>, selected: usize) -> Option<Self> {
        (!items.is_empty()).then(|| Self {
            heading: heading.to_owned(),
            selected: selected.min(items.len() - 1),
            items,
            current: None,
            keys: None,
        })
    }

    /// The list, with the item at `current` marked as the one in force and
    /// selected first.
    pub(crate) fn with_current(self, current: usize) -> Self {
        Self {
            current: Some(current),
            selected: current.min(self.items.len() - 1),
            ..self
        }
    }

    /// The list, saying `keys` is how its keys work.
    pub(crate) fn with_keys(self, keys: &str) -> Self {
        Self {
            keys: Some(keys.to_owned()),
            ..self
        }
    }

    /// Replaces the items with `items`, as they are now, keeping the
    /// selection where it can; an empty list leaves them as they were.
    pub(crate) fn set_items(&mut self, items: Vec<String>) {
        if items.is_empty() {
            return;
        }
        self.selected = self.selected.min(items.len() - 1);
        self.items = items;
    }

    /// The index of the selected item.
    pub(crate) const fn selected(&self) -> usize {
        self.selected
    }

    /// Moves, picks or closes; any other key leaves the list as it is.
    pub(crate) fn key(&mut self, code: KeyCode) -> Picked {
        match code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(self.items.len() - 1),
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = self.items.len() - 1,
            KeyCode::Enter => return Picked::Chosen(self.selected),
            KeyCode::Esc => return Picked::Closed,
            _ => {}
        }
        Picked::Open
    }

    /// The heading, the items around the selection with it marked, and how
    /// the keys work.
    pub(crate) fn rows(&self) -> Vec<Row> {
        let first = self
            .selected
            .saturating_sub(SHOWN / 2)
            .min(self.items.len().saturating_sub(SHOWN));
        let mut rows = vec![Row::plain(&self.heading)];
        for (index, item) in self.items.iter().enumerate().skip(first).take(SHOWN) {
            let mut row = Row::default();
            let (selector, style) = if index == self.selected {
                (mark::selector(), Style::new().add_modifier(Modifier::BOLD))
            } else {
                ("  ", Style::new())
            };
            let current = match self.current {
                Some(current) if current == index => mark::in_force(),
                Some(_) => "  ",
                None => "",
            };
            row.push(&format!("{selector}{current}{item}"), style);
            rows.push(row);
        }
        let more = if self.items.len() > SHOWN {
            format!(" ({} of {})", self.selected + 1, self.items.len())
        } else {
            String::new()
        };
        let keys = self
            .keys
            .as_deref()
            .unwrap_or("↑↓ to move, Enter to pick, Esc to close");
        rows.push(Row::plain(&format!("{keys}{more}")));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(picker: &Picker) -> Vec<String> {
        picker.rows().iter().map(Row::text).collect()
    }

    #[test]
    fn the_arrows_move_enter_picks_and_esc_closes() {
        let items = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
        let mut picker = Picker::new("Pick:", items, 1).unwrap();
        assert_eq!(
            labels(&picker),
            [
                "Pick:",
                "  a",
                "❯ b",
                "  c",
                "↑↓ to move, Enter to pick, Esc to close"
            ]
        );
        assert_eq!(picker.key(KeyCode::Down), Picked::Open);
        assert_eq!(picker.key(KeyCode::Down), Picked::Open);
        assert_eq!(picker.key(KeyCode::Enter), Picked::Chosen(2));
        assert_eq!(picker.key(KeyCode::Up), Picked::Open);
        assert_eq!(picker.key(KeyCode::Home), Picked::Open);
        assert_eq!(picker.key(KeyCode::Enter), Picked::Chosen(0));
        assert_eq!(picker.key(KeyCode::Char('x')), Picked::Open);
        assert_eq!(picker.key(KeyCode::Esc), Picked::Closed);
        assert!(Picker::new("Pick:", Vec::new(), 0).is_none());
    }

    #[test]
    fn a_long_list_shows_the_part_around_the_selection() {
        let items: Vec<String> = (1..=30).map(|n| n.to_string()).collect();
        let mut picker = Picker::new("Pick:", items, 0).unwrap();
        picker.key(KeyCode::End);
        let shown = labels(&picker);
        assert_eq!(shown.len(), SHOWN + 2);
        assert_eq!(shown[1], "  21");
        assert_eq!(shown[SHOWN], "❯ 30");
        assert_eq!(
            shown[SHOWN + 1],
            "↑↓ to move, Enter to pick, Esc to close (30 of 30)"
        );
    }
}
