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
    /// Oldest first.
    matches: Vec<Match>,
    /// The match the view is on, by its place among `matches`, found again
    /// each frame from `chosen`.
    current: Option<usize>,
    /// Where the match the view is on is in the output; `None` until one is
    /// picked again after an edit.
    chosen: Option<Place>,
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
            chosen: None,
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
                search.chosen = None;
            }
            KeyCode::Backspace => {
                search.typed.pop();
                search.chosen = None;
            }
            KeyCode::Up | KeyCode::Down => {
                let up = key.code == KeyCode::Up;
                search.current = search.current.map(|at| {
                    if up {
                        at.saturating_sub(1)
                    } else {
                        (at + 1).min(last)
                    }
                });
                search.chosen = search.current.map(|at| search.matches[at].place);
            }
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
    /// and holds the view on the current one: the match chosen if it is
    /// still there, or the one after where it was, which is the oldest left
    /// when output dropped it; after an edit, the match nearest the foot of
    /// what you were looking at.
    pub(super) fn search_again(&mut self, reply: &[Fitted]) {
        let Some(search) = &mut self.search else {
            return;
        };
        let rows = self.units.iter().flatten().chain(reply);
        search.matches = matches(rows, &search.typed, self.first_line);
        let current = if let Some(chosen) = search.chosen {
            search.matches.iter().position(|m| m.place >= chosen)
        } else {
            let before = search
                .matches
                .iter()
                .filter(|m| m.start.row < search.from_row);
            before.count().checked_sub(1)
        };
        search.current = current.or_else(|| search.matches.len().checked_sub(1));
        search.chosen = search.current.map(|at| search.matches[at].place);
        self.show_match(reply.len());
    }

    /// Holds the view on the current match, with `reply` rows after the
    /// finished ones: where it is when the match is in view above the
    /// search's row, and otherwise with the match in its middle, so new
    /// output doesn't move it.
    fn show_match(&mut self, reply: usize) {
        let Some(start) = self.search.as_ref().and_then(Search::current_start) else {
            return;
        };
        let room = self.room();
        let mut top = self.top_row(reply);
        if start.row < top || start.row >= top + room {
            top = start.row.saturating_sub(room / 2);
        }
        self.scroll_to(self.unit_at(top));
    }

    /// The search's row, in place of the foot row: what is typed, the
    /// match's number and the keys.
    pub(super) fn search_foot(&self) -> Option<String> {
        let search = self.search.as_ref()?;
        let sep = mark::separator();
        // A count waits for something to count.
        let count = if search.typed.is_empty() {
            String::new()
        } else {
            let at = search.current.map_or(0, |at| at + 1);
            format!("{sep}{at} of {}", search.matches.len())
        };
        Some(format!(
            "Find: {}{count}{sep}{} match{sep}Enter keep{sep}Esc back",
            search.typed,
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
        for (at, &Match { start, end, .. }) in search.matches.iter().enumerate() {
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
    fn current_start(&self) -> Option<Point> {
        self.matches.get(self.current?).map(|m| m.start)
    }
}

/// Where a match is in the output: its line, counted from the first the
/// output ever had, and its place in that line. Lines a command's output
/// dropped from its front still count, so a match keeps its place.
type Place = (usize, usize);

/// A match: its first cell and last, and its place.
#[derive(Clone, Copy)]
struct Match {
    start: Point,
    end: Point,
    place: Place,
}

/// Every place `typed` is found in `rows`, ignoring case, each line taken
/// whole across the rows it was wrapped into, the first line numbered
/// `first_line`.
fn matches<'a>(
    rows: impl Iterator<Item = &'a Fitted>,
    typed: &str,
    first_line: usize,
) -> Vec<Match> {
    let wanted: Vec<String> = typed.graphemes(true).map(str::to_lowercase).collect();
    let mut found = Vec::new();
    if wanted.is_empty() {
        return found;
    }
    let mut line: Vec<(String, Point)> = Vec::new();
    let mut number = first_line;
    for (row, (text, join)) in rows.enumerate() {
        let indent = match *join {
            Join::New => {
                if row > 0 {
                    found_in(&line, &wanted, number, &mut found);
                    number += 1;
                }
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
        let graphemes: Vec<&str> = text
            .spans
            .iter()
            .flat_map(|span| span.content.graphemes(true))
            .collect();
        // A row ends at its last mark, as a copy of it does, before any
        // blanks that paint it to the edge.
        let end = graphemes.iter().rposition(|grapheme| *grapheme != " ");
        for grapheme in &graphemes[..end.map_or(0, |end| end + 1)] {
            if column >= indent {
                line.push((grapheme.to_lowercase(), Point { row, column }));
            }
            column = column.saturating_add(grapheme.cell_width());
        }
    }
    found_in(&line, &wanted, number, &mut found);
    found
}

/// Adds where `wanted` is found in `line`, the line numbered `number`, to
/// `found`.
fn found_in(line: &[(String, Point)], wanted: &[String], number: usize, found: &mut Vec<Match>) {
    for (at, window) in line.windows(wanted.len()).enumerate() {
        if window
            .iter()
            .zip(wanted)
            .all(|((have, _), want)| have == want)
        {
            found.push(Match {
                start: window[0].1,
                end: window[window.len() - 1].1,
                place: (number, at),
            });
        }
    }
}
