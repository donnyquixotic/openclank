//! What may be drawn: a unit fitted to its width as ratatui will draw it,
//! and the start of a text that fits a number of cells, or the text cut
//! to them.

use ratatui::buffer::CellWidth;
use ratatui::text::Line;
use unicode_segmentation::UnicodeSegmentation;

use crate::row::{Join, Row};

/// A line as drawn, with how it joins the line before.
pub(crate) type Fitted = (Line<'static>, Join);

/// The rows of `unit` wrapped to `width`, or none when no column fits.
pub(crate) fn fit_unit(unit: &[Row], width: u16) -> Vec<Line<'static>> {
    fit_unit_joined(unit, width)
        .into_iter()
        .map(|(line, _)| line)
        .collect()
}

/// Where row `at` of `unit` begins once its rows are wrapped to `width`.
pub(crate) fn fitted_at(unit: &[Row], width: u16, at: usize) -> usize {
    fit_unit_joined(&unit[..at], width).len()
}

/// As [`fit_unit`], each line with how it joins the one before.
pub(crate) fn fit_unit_joined(unit: &[Row], width: u16) -> Vec<Fitted> {
    if width == 0 {
        return Vec::new();
    }
    unit.iter().flat_map(|row| row.wrap_joined(width)).collect()
}

/// The longest start of `text` that fits in `cells`, ending before the first
/// grapheme that does not fit, however narrow the ones after it.
pub(crate) fn fitting_prefix(text: &str, cells: u16) -> &str {
    let mut used = 0;
    for (at, grapheme) in text.grapheme_indices(true) {
        used += usize::from(grapheme.cell_width());
        if used > usize::from(cells) {
            return &text[..at];
        }
    }
    text
}

/// `text` as drawn, in at most `width` cells, ending in an ellipsis when
/// cut.
pub(crate) fn cut(text: &str, width: u16) -> String {
    let text = crate::row::sanitize(text);
    let whole = fitting_prefix(&text, width);
    if whole.len() == text.len() {
        return whole.to_owned();
    }
    let ellipsis = fitting_prefix(crate::mark::ellipsis(), width);
    let room = width.saturating_sub(self::width(ellipsis));
    format!("{}{ellipsis}", fitting_prefix(&text, room))
}

/// How many cells `text` takes.
pub(crate) fn width(text: &str) -> u16 {
    text.graphemes(true).fold(0, |used, grapheme| {
        used.saturating_add(grapheme.cell_width())
    })
}

#[cfg(test)]
mod tests {
    use super::{fit_unit, fitting_prefix};
    use crate::row::Row;

    #[test]
    fn a_prefix_stops_before_the_first_grapheme_that_does_not_fit() {
        assert_eq!(fitting_prefix("abc", 2), "ab");
        assert_eq!(fitting_prefix("a\u{754C}b", 2), "a");
        assert_eq!(fitting_prefix("abc", 9), "abc");
    }

    #[test]
    fn a_unit_is_wrapped_to_its_width_and_drawn_nowhere_in_none() {
        let unit = [Row::plain("ab cdefgh")];
        assert_eq!(fit_unit(&unit, 20).len(), 1);
        assert_eq!(fit_unit(&unit, 20)[0].to_string(), "ab cdefgh");
        assert_eq!(fit_unit(&unit, 0), Vec::<ratatui::text::Line>::new());
    }
}
