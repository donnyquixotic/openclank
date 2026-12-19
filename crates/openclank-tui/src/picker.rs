//! A list to pick one item from: the arrows move the selection, Enter
//! picks it, and Esc closes the list. A long list shows the part around
//! the selection. A list may head one of several tabs, may show rows to
//! read above its items, may show one item it can't pick, and a read-only
//! one only shows its lines.

use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use crate::mark;
use crate::row::Row;
use crate::theme::{self, Role};

/// The most items shown at once.
const SHOWN: usize = 10;

/// One open list.
pub(crate) struct Picker {
    heading: Row,
    /// Whether an item can be picked; a read-only list has no selection.
    picking: bool,
    /// Whether the heading is a row of tabs, which Tab switches.
    tabbed: bool,
    /// Rows to read between the heading and the items.
    details: Vec<Row>,
    /// Never empty while picking.
    items: Vec<String>,
    selected: usize,
    /// The item in force, such as the current model, marked ●.
    current: Option<usize>,
    /// The item shown dim, which the selection passes over.
    disabled: Option<usize>,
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
            heading: Row::plain(heading),
            picking: true,
            tabbed: false,
            details: Vec::new(),
            selected: selected.min(items.len() - 1),
            items,
            current: None,
            disabled: None,
        })
    }

    /// `rows` to read under `heading`, with nothing to pick.
    pub(crate) const fn text(heading: Row, rows: Vec<Row>) -> Self {
        Self {
            heading,
            picking: false,
            tabbed: false,
            details: rows,
            items: Vec::new(),
            selected: 0,
            current: None,
            disabled: None,
        }
    }

    /// The list under `heading` in place of its own, with `rows` to read
    /// above its items.
    pub(crate) fn with_details(self, heading: Row, rows: Vec<Row>) -> Self {
        Self {
            heading,
            details: rows,
            ..self
        }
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

    /// The list, with the item at `disabled`, if any, shown dim and never
    /// selected.
    pub(crate) fn with_disabled(self, disabled: Option<usize>) -> Self {
        Self { disabled, ..self }
    }

    /// The list headed by `tabs`, the one at `active` marked, in place of
    /// its heading.
    pub(crate) fn tabbed(self, tabs: &[&str], active: usize) -> Self {
        let mut heading = Row::default();
        for (index, tab) in tabs.iter().enumerate() {
            let style = if index == active {
                Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED)
            } else {
                theme::style(Role::Dim)
            };
            if index > 0 {
                heading.push(" ", Style::new());
            }
            heading.push(&format!(" {tab} "), style);
        }
        Self {
            heading,
            tabbed: true,
            ..self
        }
    }

    /// The list as lines to read, none of which can be picked.
    pub(crate) fn read_only(self) -> Self {
        Self {
            picking: false,
            ..self
        }
    }

    /// Moves, picks or closes; any other key leaves the list as it is.
    pub(crate) fn key(&mut self, code: KeyCode) -> Picked {
        if !self.picking {
            return if code == KeyCode::Esc {
                Picked::Closed
            } else {
                Picked::Open
            };
        }
        let all = 0..self.items.len();
        match code {
            KeyCode::Up => self.selected = self.first_pickable((0..self.selected).rev()),
            KeyCode::Down => self.selected = self.first_pickable(self.selected + 1..all.end),
            KeyCode::Home => self.selected = self.first_pickable(all),
            KeyCode::End => self.selected = self.first_pickable(all.rev()),
            KeyCode::Enter => return Picked::Chosen(self.selected),
            KeyCode::Esc => return Picked::Closed,
            _ => {}
        }
        Picked::Open
    }

    /// The first of `order` that isn't the disabled item, or the selection
    /// when there is none.
    fn first_pickable(&self, mut order: impl Iterator<Item = usize>) -> usize {
        order
            .find(|&index| Some(index) != self.disabled)
            .unwrap_or(self.selected)
    }

    /// Where among [`Self::rows`] the selection is, in a list that can be
    /// picked from.
    pub(crate) fn selected_row(&self) -> Option<usize> {
        self.picking
            .then(|| 1 + self.details.len() + self.selected - self.first())
    }

    /// The first item shown: the selection stays near the middle of what
    /// shows.
    fn first(&self) -> usize {
        self.selected
            .saturating_sub(SHOWN / 2)
            .min(self.items.len().saturating_sub(SHOWN))
    }

    /// The heading, the items around the selection with it marked, and how
    /// the keys work.
    pub(crate) fn rows(&self) -> Vec<Row> {
        let first = self.first();
        let mut rows = vec![self.heading.clone()];
        rows.extend(self.details.iter().cloned());
        if !self.picking {
            rows.extend(
                self.items
                    .iter()
                    .map(|item| Row::plain(&format!("  {item}"))),
            );
            rows.push(Row::plain(if self.tabbed {
                "Tab switches, Esc to close"
            } else {
                "Esc to close"
            }));
            return rows;
        }
        for (index, item) in self.items.iter().enumerate().skip(first).take(SHOWN) {
            let mut row = Row::default();
            let (selector, style) = if index == self.selected {
                (mark::selector(), Style::new().add_modifier(Modifier::BOLD))
            } else if Some(index) == self.disabled {
                ("  ", theme::style(Role::Dim))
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
        let tab = if self.tabbed { "Tab switches, " } else { "" };
        let keys = format!(
            "{} to move, Enter to pick, {tab}Esc to close",
            mark::arrows()
        );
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
