//! Search in the full-screen view: what you type is found anywhere on
//! screen's conversation or thread, ignoring case and across the rows a
//! line was wrapped into. Matches are numbered from the oldest, so new
//! output adds to the count without moving you; ↑ and ↓ go to an older or
//! a newer match, Enter keeps the view there, and Esc puts it back.

use ratatui::buffer::{Buffer, CellWidth};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use unicode_segmentation::UnicodeSegmentation;

use super::{Conversation, Point, Used};
use crate::mark;
use crate::row::Join;
use crate::screen::Fitted;

/// One search, open in one view.
pub(super) struct Search {
    typed: String,
    /// Each match's first cell and last, oldest first.
    matches: Vec<(Point, Point)>,
    /// The match the view is on, by its place among `matches`; `None` until
    /// one is picked again after an edit.
    current: Option<usize>,
    /// The row at the foot of what you were looking at when search opened,
    /// nearest which each edit picks its match.
    from_row: usize,
    /// Where the view was when search opened, which Esc puts back.
    from_top: Option<(usize, usize)>,
}

impl Conversation {
    /// Opens search for `typed`, from where the view is now, with `reply`
    /// rows after the finished ones.
    pub(in crate::terminal) fn find(&mut self, typed: String, reply: usize) {
        self.search = Some(Search {
            typed,
            matches: Vec::new(),
            current: None,
            from_row: self.top_row(reply) + usize::from(self.area.height),
            from_top: self.top,
        });
    }

    /// Whether search is open.
    pub(in crate::terminal) const fn searching(&self) -> bool {
        self.search.is_some()
    }

    /// What `key` does while search is open: every key but a control one
    /// stays with it, so none can answer a question; Enter and Esc close it,
    /// saying whether its place is kept.
    pub(super) fn search_key(&mut self, key: KeyEvent, reply: usize) -> Used {
        let Some(search) = &mut self.search else {
            return Used::Not;
        };
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return Used::Not;
        }
        let last = search.matches.len().saturating_sub(1);
        match key.code {
            KeyCode::Char(typed) => {
                search.typed.push(typed);
                search.current = None;
            }
            KeyCode::Backspace => {
                search.typed.pop();
                search.current = None;
            }
            KeyCode::Up => search.current = search.current.map(|at| at.saturating_sub(1)),
            KeyCode::Down => search.current = search.current.map(|at| (at + 1).min(last)),
            KeyCode::Enter => {
                self.search = None;
                return Used::Searched { kept: true };
            }
            KeyCode::Esc => {
                self.top = search.from_top;
                self.search = None;
                return Used::Searched { kept: false };
            }
            _ => {}
        }
        self.show_match(reply);
        Used::View
    }

    /// Finds the matches among the rows, `reply` after the finished ones,
    /// and keeps the view on the current one; after an edit, the match
    /// nearest the foot of what you were looking at is picked, and when
    /// output that went drops the current one, the oldest left is.
    pub(super) fn search_again(&mut self, reply: &[Fitted]) {
        let Some(search) = &mut self.search else {
            return;
        };
        search.matches = matches(self.units.iter().flatten().chain(reply), &search.typed);
        let count = search.matches.len();
        let picked = match search.current {
            Some(at) if at < count => return,
            Some(_) => 0,
            None => {
                let before = search
                    .matches
                    .iter()
                    .filter(|(start, _)| start.row < search.from_row);
                before.count().saturating_sub(1)
            }
        };
        search.current = (count > 0).then_some(picked);
        self.show_match(reply.len());
    }

    /// Holds the view on the current match, with `reply` rows after the
    /// finished ones: where it is when the match is in view, and otherwise
    /// with the match in its middle, so new output doesn't move it.
    fn show_match(&mut self, reply: usize) {
        let Some((start, _)) = self.search.as_ref().and_then(Search::current_match) else {
            return;
        };
        let height = usize::from(self.area.height);
        let mut top = self.top_row(reply);
        if start.row < top || start.row >= top + height.saturating_sub(1) {
            top = start.row.saturating_sub(height / 2);
        }
        self.scroll_to(self.unit_at(top));
    }

    /// Takes off the current match's number the matches in the first
    /// `rows`, which a command's output dropped from its front; when the
    /// current one went with them, the oldest left is current.
    pub(super) fn search_dropped(&mut self, rows: usize) {
        if let Some(search) = &mut self.search {
            let gone = search
                .matches
                .iter()
                .filter(|(start, _)| start.row < rows)
                .count();
            search.current = search.current.map(|at| at.saturating_sub(gone));
        }
    }

    /// The search's row, in place of the foot row: what is typed, the
    /// match's number and the keys.
    pub(super) fn search_foot(&self) -> Option<String> {
        let search = self.search.as_ref()?;
        let sep = mark::separator();
        let at = search.current.map_or(0, |at| at + 1);
        Some(format!(
            "Find: {}{sep}{at} of {}{sep}{} match{sep}Enter keep{sep}Esc back",
            search.typed,
            search.matches.len(),
            mark::arrows()
        ))
    }

    /// Marks the matches in view in `area` of `buffer`, from row `top`: the
    /// current one reversed, the others underlined.
    pub(super) fn mark_matches(&self, buffer: &mut Buffer, area: Rect, top: usize) {
        let Some(search) = &self.search else {
            return;
        };
        let bottom = top + usize::from(area.height);
        for (at, &(start, end)) in search.matches.iter().enumerate() {
            if end.row < top || start.row >= bottom {
                continue;
            }
            let mark = if search.current == Some(at) {
                Modifier::REVERSED
            } else {
                Modifier::UNDERLINED
            };
            for row in start.row.max(top)..=end.row.min(bottom - 1) {
                let from = if row == start.row { start.column } else { 0 };
                let to = if row == end.row {
                    end.column + 1
                } else {
                    area.width
                };
                let y = area.y + u16::try_from(row - top).unwrap_or(0);
                for x in area.x + from..area.right().min(area.x.saturating_add(to)) {
                    buffer[(x, y)].modifier.insert(mark);
                }
            }
        }
    }
}

impl Search {
    fn current_match(&self) -> Option<(Point, Point)> {
        self.matches.get(self.current?).copied()
    }
}

/// Every place `typed` is found in `rows`, ignoring case, each line taken
/// whole across the rows it was wrapped into.
fn matches<'a>(rows: impl Iterator<Item = &'a Fitted>, typed: &str) -> Vec<(Point, Point)> {
    let wanted: Vec<String> = typed.graphemes(true).map(str::to_lowercase).collect();
    let mut found = Vec::new();
    if wanted.is_empty() {
        return found;
    }
    let mut line: Vec<(String, Point)> = Vec::new();
    for (row, (text, join)) in rows.enumerate() {
        let indent = match *join {
            Join::New => {
                found_in(&line, &wanted, &mut found);
                line.clear();
                0
            }
            Join::Wrapped { hang, space } => {
                if space {
                    line.push((" ".to_owned(), Point { row, column: hang }));
                }
                hang
            }
        };
        let mut column = 0_u16;
        for grapheme in text
            .spans
            .iter()
            .flat_map(|span| span.content.graphemes(true))
        {
            if column >= indent {
                line.push((grapheme.to_lowercase(), Point { row, column }));
            }
            column = column.saturating_add(grapheme.cell_width());
        }
    }
    found_in(&line, &wanted, &mut found);
    found
}

/// Adds where `wanted` is found in `line` to `found`.
fn found_in(line: &[(String, Point)], wanted: &[String], found: &mut Vec<(Point, Point)>) {
    for window in line.windows(wanted.len()) {
        if window
            .iter()
            .zip(wanted)
            .all(|((have, _), want)| have == want)
        {
            found.push((window[0].1, window[window.len() - 1].1));
        }
    }
}
