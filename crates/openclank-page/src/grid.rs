//! The phone's screen as the page keeps it between updates: a cell for each
//! column of each row, a wide symbol taking its cell and the next. A whole
//! update or a new size starts it blank; the cells of an update are drawn
//! over what was there.

use openclank_noise::{Style, Update};

/// What one column of a row holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    /// A symbol, two columns across when `wide`.
    Cell {
        symbol: String,
        style: Style,
        wide: bool,
    },
    /// The second column of the wide symbol before it.
    Tail,
}

/// Text in one style, as the page paints a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub text: String,
    pub style: Style,
    /// Whether it's one symbol two columns across.
    pub wide: bool,
}

/// The screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grid {
    width: u16,
    height: u16,
    /// Row by row.
    slots: Vec<Slot>,
    cursor: Option<(u16, u16)>,
}

fn blank() -> Slot {
    Slot::Cell {
        symbol: " ".to_owned(),
        style: Style::default(),
        wide: false,
    }
}

impl Grid {
    /// The rows.
    #[must_use]
    pub const fn height(&self) -> u16 {
        self.height
    }

    /// The columns.
    #[must_use]
    pub const fn width(&self) -> u16 {
        self.width
    }

    /// Where the cursor shows, if it does.
    #[must_use]
    pub const fn cursor(&self) -> Option<(u16, u16)> {
        self.cursor
    }

    /// Draws `update` and returns the rows it changed: every row after a
    /// whole update or a new size. A cell outside the screen is left out,
    /// and a wide symbol cut in half by a cell drawn over it goes blank.
    pub fn apply(&mut self, update: &Update) -> Vec<u16> {
        let mut changed = Vec::new();
        if update.whole || (update.width, update.height) != (self.width, self.height) {
            self.width = update.width;
            self.height = update.height;
            self.slots = vec![blank(); usize::from(update.width) * usize::from(update.height)];
            changed.extend(0..update.height);
        }
        self.cursor = update.cursor;
        let width = usize::from(self.width);
        for cell in &update.cells {
            let columns = if cell.wide { 2 } else { 1 };
            if cell.y >= self.height || usize::from(cell.x) + columns > width {
                continue;
            }
            let start = usize::from(cell.y) * width;
            let at = start + usize::from(cell.x);
            if self.slots[at] == Slot::Tail {
                self.slots[at - 1] = blank();
            }
            let after = at + columns;
            if after < start + width && self.slots[after] == Slot::Tail {
                self.slots[after] = blank();
            }
            if !cell.wide
                && let Slot::Cell { wide: true, .. } = self.slots[at]
            {
                self.slots[at + 1] = blank();
            }
            self.slots[at] = Slot::Cell {
                symbol: cell.symbol.clone(),
                style: cell.style,
                wide: cell.wide,
            };
            if cell.wide {
                self.slots[at + 1] = Slot::Tail;
            }
            if !changed.contains(&cell.y) {
                changed.push(cell.y);
            }
        }
        changed
    }

    /// Row `y` as runs to paint, left to right, without the blank end of
    /// the row: each wide symbol a run of its own, and neighbours in one
    /// style joined.
    #[must_use]
    pub fn runs(&self, y: u16) -> Vec<Run> {
        let width = usize::from(self.width);
        let start = usize::from(y) * width;
        let Some(row) = self.slots.get(start..start + width) else {
            return Vec::new();
        };
        let end = row
            .iter()
            .rposition(|slot| *slot != blank())
            .map_or(0, |last| last + 1);
        let mut runs: Vec<Run> = Vec::new();
        for slot in &row[..end] {
            let Slot::Cell {
                symbol,
                style,
                wide,
            } = slot
            else {
                continue;
            };
            match runs.last_mut() {
                Some(run) if !run.wide && !wide && run.style == *style => run.text.push_str(symbol),
                _ => runs.push(Run {
                    text: symbol.clone(),
                    style: *style,
                    wide: *wide,
                }),
            }
        }
        runs
    }
}

#[cfg(test)]
mod tests;
