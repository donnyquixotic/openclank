//! A list to pick one item from: the arrows move the selection, Enter
//! picks it, and Esc closes the list. A long list shows the part around
//! the selection. A list may head one of several tabs, may show rows to
//! read above its items, may show one item it can't pick, may show dim
//! columns beside its items where the width allows, may narrow as you
//! type, and a read-only one only shows its lines.

use openclank_core::redact::Redactor;
use ratatui::crossterm::event::KeyCode;
use ratatui::style::{Modifier, Style};

use crate::filter::{Edit, Filter, holds};
use crate::row::Row;
use crate::theme::{self, Role};
use crate::{mark, screen};

/// The most items shown at once.
const SHOWN: usize = 10;

/// One open list.
pub(crate) struct Picker {
    heading: Row,
    /// Whether an item can be picked; a read-only list has no selection.
    picking: bool,
    /// What the keys' line says of Tab, whose work is the app's; empty in
    /// a list that Tab does nothing in.
    tab: &'static str,
    /// Rows to read between the heading and the items.
    details: Vec<Row>,
    /// Never empty while picking.
    items: Vec<String>,
    /// An item the filter matches, unless none does.
    selected: usize,
    /// What a filter is typed among, as "No model matches" names them;
    /// `None` for a list that typing doesn't narrow.
    entries: Option<&'static str>,
    filter: Filter,
    /// The item in force, such as the current model, marked ●.
    current: Option<usize>,
    /// The item shown dim, which the selection passes over.
    disabled: Option<usize>,
    /// Each item's cells, as many for every item, in the order they are
    /// left out from the last when the width runs short.
    columns: Vec<Vec<String>>,
    /// What the columns hold, after the heading while the first shows
    /// and isn't blank.
    columns_note: String,
}

/// What typing does to an open list that has no filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Typing {
    Ignored,
    /// It closes the list and goes into the input.
    Closes,
    /// Nothing, and Enter sends what's typed, which answers as the item at
    /// this index does.
    Answers(usize),
    /// As [`Typing::Answers`], but what's typed isn't a message Enter sends.
    Holds(usize),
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
            tab: "",
            details: Vec::new(),
            selected: selected.min(items.len() - 1),
            entries: None,
            filter: Filter::new(items.len()),
            items,
            current: None,
            disabled: None,
            columns: Vec::new(),
            columns_note: String::new(),
        })
    }

    /// `rows` to read under `heading`, with nothing to pick.
    pub(crate) fn text(heading: Row, rows: Vec<Row>) -> Self {
        Self {
            heading,
            picking: false,
            tab: "",
            details: rows,
            items: Vec::new(),
            selected: 0,
            entries: None,
            filter: Filter::new(0),
            current: None,
            disabled: None,
            columns: Vec::new(),
            columns_note: String::new(),
        }
    }

    /// The list, with `rows` to read above its items.
    pub(crate) fn with_details(self, rows: Vec<Row>) -> Self {
        Self {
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

    /// The list, with each item's `columns` beside it, under a heading
    /// that ends with `note` while the first column shows and isn't blank.
    pub(crate) fn with_columns(self, note: &str, columns: Vec<Vec<String>>) -> Self {
        Self {
            columns,
            columns_note: note.to_owned(),
            ..self
        }
    }

    /// The list, narrowed as you type to the items that hold what is
    /// typed when `entries` names what they are.
    pub(crate) fn filtered(self, entries: Option<&'static str>) -> Self {
        Self { entries, ..self }
    }

    /// What is typed to narrow the list, on one that typing narrows.
    pub(crate) fn filter(&self) -> Option<&str> {
        self.entries.map(|_| self.filter.typed())
    }

    /// Adds `text`, pasted, to the filter of a list that typing narrows.
    pub(crate) fn filter_more(&mut self, text: &str) {
        self.filter.push(text);
        self.narrow();
    }

    /// Keeps the items that hold the filter and selects the first.
    fn narrow(&mut self) {
        let items = &self.items;
        self.filter
            .narrow(items.len(), |index, filter| holds(&items[index], filter));
        self.selected = self.first_pickable(self.filter.matching().iter().copied());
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
            tab: "Tab switches, ",
            ..self
        }
    }

    /// The list, whose keys' line says Tab picks an item as the default.
    pub(crate) fn with_default_key(self) -> Self {
        Self {
            tab: "Tab to pick as default, ",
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

    /// Moves, filters, picks or closes; any other key leaves the list as
    /// it is.
    pub(crate) fn key(&mut self, code: KeyCode) -> Picked {
        if !self.picking {
            return if code == KeyCode::Esc {
                Picked::Closed
            } else {
                Picked::Open
            };
        }
        if self.entries.is_some() {
            match self.filter.key(code) {
                Edit::Changed => {
                    self.narrow();
                    return Picked::Open;
                }
                Edit::Close => return Picked::Closed,
                Edit::Unchanged => {}
            }
        }
        let shown = self.filter.matching().iter().copied();
        let selected = self.selected;
        self.selected = match code {
            KeyCode::Up => self.first_pickable(shown.rev().filter(|&at| at < selected)),
            KeyCode::Down => self.first_pickable(shown.filter(|&at| at > selected)),
            KeyCode::Home => self.first_pickable(shown),
            KeyCode::End => self.first_pickable(shown.rev()),
            KeyCode::Enter => return self.selection().map_or(Picked::Open, Picked::Chosen),
            KeyCode::Esc => return Picked::Closed,
            _ => return Picked::Open,
        };
        Picked::Open
    }

    /// The item selected, unless the filter matches none.
    pub(crate) fn selection(&self) -> Option<usize> {
        self.shown_at().map(|_| self.selected)
    }

    /// Where the selection is among the items shown, unless none is.
    fn shown_at(&self) -> Option<usize> {
        let matching = self.filter.matching();
        matching.iter().position(|&index| index == self.selected)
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
        let filter_row = usize::from(self.entries.is_some());
        let at = self.shown_at().filter(|_| self.picking)?;
        Some(1 + self.details.len() + filter_row + at - self.first())
    }

    /// Where among the items shown the first on screen is: the selection
    /// stays near the middle of what shows.
    fn first(&self) -> usize {
        self.shown_at()
            .unwrap_or(0)
            .saturating_sub(SHOWN / 2)
            .min(self.filter.matching().len().saturating_sub(SHOWN))
    }

    /// The heading, the filter with `redactor`'s keys hidden, the items
    /// around the selection with it marked and as many of their columns as
    /// fit `width`, and how the keys work, among them what `typing` does.
    pub(crate) fn rows(&self, width: u16, typing: Typing, redactor: &Redactor) -> Vec<Row> {
        let close = match self.filter() {
            Some("") => "type to filter, Esc to close",
            Some(_) => "type to filter, Esc to clear",
            None => match typing {
                Typing::Ignored | Typing::Answers(_) | Typing::Holds(_) => "Esc to close",
                Typing::Closes => "Esc or type to close",
            },
        };
        let tab = self.tab;
        let mut rows = vec![self.heading.clone()];
        rows.extend(self.details.iter().cloned());
        if !self.picking {
            rows.extend(
                self.items
                    .iter()
                    .map(|item| Row::plain(&format!("  {item}"))),
            );
            rows.push(Row::plain(&format!("{tab}{close}")));
            return rows;
        }
        let selected = match typing {
            Typing::Ignored | Typing::Closes => self.selected,
            Typing::Answers(index) | Typing::Holds(index) => index,
        };
        let labels: Vec<String> = (0..self.items.len())
            .map(|index| self.label(index, selected))
            .collect();
        let label_width = labels.iter().map(|label| cells(label)).max().unwrap_or(0);
        let widths = self.column_widths(width, label_width);
        let matching = self.filter.matching();
        if self.entries.is_some() {
            rows[0].push(&self.filter.count(self.items.len()), Style::new());
        }
        if widths.first().is_some_and(|&first| first > 0) {
            rows[0].push(&format!("  {}", self.columns_note), theme::style(Role::Dim));
        }
        if let Some(entries) = self.entries {
            rows.push(self.filter.row(redactor, width));
            if matching.is_empty() {
                rows.push(Row::plain(&format!("No {entries} matches")));
            }
        }
        for &index in matching.iter().skip(self.first()).take(SHOWN) {
            let label = &labels[index];
            let style = if index == selected {
                Style::new().add_modifier(Modifier::BOLD)
            } else if Some(index) == self.disabled {
                theme::style(Role::Dim)
            } else {
                Style::new()
            };
            let mut row = Row::default();
            row.push(label, style);
            let shown = self.shown_cells(index, &widths);
            if !shown.is_empty() {
                let pad = " ".repeat(label_width - cells(label));
                row.push(&format!("{pad}{shown}"), theme::style(Role::Dim));
            }
            rows.push(row);
        }
        let more = if matching.len() > SHOWN {
            let at = self.shown_at().unwrap_or(0);
            format!(" ({} of {})", at + 1, matching.len())
        } else {
            String::new()
        };
        let keys = format!("{} to move, Enter to pick, {tab}{close}", mark::arrows());
        let keys = Row::plain(&format!("{keys}{more}"));
        let drafting = match typing {
            Typing::Ignored | Typing::Closes => {
                rows.push(keys);
                return rows;
            }
            Typing::Answers(_) => Row::plain("Enter sends what you typed, Esc closes"),
            Typing::Holds(_) => Row::plain("Clear the text to pick, Esc closes"),
        };
        // Blank rows where the list's own keys would wrap to more, so its
        // height stays as you type.
        let spare = keys
            .wrap(width)
            .len()
            .saturating_sub(drafting.wrap(width).len());
        rows.push(drafting);
        rows.extend(vec![Row::default(); spare]);
        rows
    }

    /// The item at `index`, after the selector or its room and the mark of
    /// the item in force or its room.
    fn label(&self, index: usize, selected: usize) -> String {
        let selector = if index == selected {
            mark::selector()
        } else {
            "  "
        };
        let current = match self.current {
            Some(current) if current == index => mark::in_force(),
            Some(_) => "  ",
            None => "",
        };
        format!("{selector}{current}{}", self.items[index])
    }

    /// The widths of the columns that fit whole, from the first, beside
    /// items `label_width` cells wide in `width`, each two cells after what
    /// comes before it; a blank column takes no room.
    fn column_widths(&self, width: u16, label_width: usize) -> Vec<usize> {
        let count = self.columns.first().map_or(0, Vec::len);
        let mut used = label_width;
        (0..count)
            .map(|column| {
                self.columns
                    .iter()
                    .map(|item| item.get(column).map_or(0, |cell| cells(cell)))
                    .max()
                    .unwrap_or(0)
            })
            .take_while(|&column_width| {
                used += column_width + 2 * usize::from(column_width > 0);
                used <= usize::from(width)
            })
            .collect()
    }

    /// The cells of the item at `index` in columns `widths` wide, each two
    /// cells after what comes before it; empty when they are blank.
    fn shown_cells(&self, index: usize, widths: &[usize]) -> String {
        let mut shown = String::new();
        let item = self.columns.get(index).into_iter().flatten();
        for (cell, &width) in item.zip(widths).filter(|&(_, &width)| width > 0) {
            shown.push_str("  ");
            shown.push_str(cell);
            shown.push_str(&" ".repeat(width - cells(cell)));
        }
        shown.trim_end().to_owned()
    }
}

/// How many cells `text` takes.
fn cells(text: &str) -> usize {
    usize::from(screen::width(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(picker: &Picker) -> Vec<String> {
        labels_at(picker, 80)
    }

    fn labels_at(picker: &Picker, width: u16) -> Vec<String> {
        picker
            .rows(width, Typing::Ignored, &Redactor::default())
            .iter()
            .map(Row::text)
            .collect()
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

    #[test]
    fn columns_beside_the_items_go_from_the_last_as_the_width_runs_short() {
        let cells = |cells: [&str; 3]| cells.map(str::to_owned).to_vec();
        let items = vec!["alpha".to_owned(), "b".to_owned()];
        let picker = Picker::new("Pick", items, 0).unwrap().with_columns(
            "per unit",
            vec![cells(["$1/$2", "1M", "best"]), cells(["", "32k", ""])],
        );
        let at = |width| labels_at(&picker, width)[..3].to_vec();
        assert_eq!(
            at(25),
            [
                "Pick  per unit",
                "❯ alpha  $1/$2  1M   best",
                "  b             32k"
            ]
        );
        assert_eq!(
            at(24),
            [
                "Pick  per unit",
                "❯ alpha  $1/$2  1M",
                "  b             32k"
            ]
        );
        assert_eq!(at(18), ["Pick  per unit", "❯ alpha  $1/$2", "  b"]);
        assert_eq!(at(13), ["Pick", "❯ alpha", "  b"]);
        let rows = picker.rows(25, Typing::Ignored, &Redactor::default());
        let styles: Vec<Style> = rows[1].wrap(25)[0]
            .spans
            .iter()
            .map(|span| span.style)
            .collect();
        assert_eq!(
            styles,
            [
                Style::new().add_modifier(Modifier::BOLD),
                theme::style(Role::Dim)
            ],
            "only the item is bold"
        );
        let unpriced = Picker::new("Pick", vec!["b".to_owned()], 0)
            .unwrap()
            .with_columns("per unit", vec![cells(["", "32k", ""])]);
        assert_eq!(labels_at(&unpriced, 80)[..2], ["Pick", "❯ b  32k"]);
    }

    #[test]
    fn the_filter_row_is_cut_to_the_width() {
        let items = vec!["alpha".to_owned(), "beta".to_owned()];
        let mut picker = Picker::new("Pick", items, 0)
            .unwrap()
            .filtered(Some("item"));
        picker.filter_more(&"a".repeat(100));
        let rows = picker.rows(44, Typing::Ignored, &Redactor::default());
        assert_eq!(rows[1].wrap(44).len(), 1, "{}", rows[1].text());
        assert_eq!(rows[2].text(), "No item matches");
    }
}
