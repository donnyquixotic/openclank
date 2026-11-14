//! What may be drawn: a unit fitted to its width as ratatui will draw it,
//! and checked once more in that form, since fitting can bring text together
//! that the unit's screen saw apart. A unit whose drawn form the screen
//! would change is withheld whole. Command consent additionally requires explicit
//! completeness from sanitization and wrapping, so substituted characters cannot authorize.

use ratatui::buffer::CellWidth;
use ratatui::text::Line;
use unicode_segmentation::UnicodeSegmentation;

use oclank_core::redact::{Redactor, WITHHELD_MESSAGE};

use crate::row::Row;

/// Complete rows fitted to `width`, or none when no column or the screen prevents display.
pub(crate) fn fit_unit(
    unit: &[Row],
    width: u16,
    redactor: &Redactor,
) -> Option<Vec<Line<'static>>> {
    fit(unit, width, redactor, false)
}

/// A command display is available only when no original character was replaced or dropped.
pub(crate) fn fit_command(
    unit: &[Row],
    width: u16,
    redactor: &Redactor,
) -> Option<Vec<Line<'static>>> {
    fit(unit, width, redactor, true)
}

fn fit(
    unit: &[Row],
    width: u16,
    redactor: &Redactor,
    require_complete: bool,
) -> Option<Vec<Line<'static>>> {
    if width == 0 {
        return None;
    }
    let mut complete = true;
    let lines: Vec<Line<'static>> = unit
        .iter()
        .flat_map(|row| {
            if require_complete {
                let wrapped = row.wrap_checked(width);
                complete &= wrapped.complete;
                wrapped.lines
            } else {
                row.wrap(width)
            }
        })
        .collect();
    if require_complete && !complete {
        return None;
    }
    let drawn = lines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    (redactor.screen(&drawn) == drawn).then_some(lines)
}

/// The whole of a withheld unit at `width`: `[!]`, or `!` where that does
/// not fit, or nothing in no width at all.
pub(crate) fn withheld(width: u16) -> Vec<Line<'static>> {
    if width == 0 {
        Vec::new()
    } else {
        vec![withheld_line(width)]
    }
}

/// The one line a withheld unit is drawn as at `width`, empty when no cell
/// can hold it.
pub(crate) fn withheld_line(width: u16) -> Line<'static> {
    match width {
        0 => Line::default(),
        1 | 2 => Line::raw("!"),
        _ => Line::raw(WITHHELD_MESSAGE),
    }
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

#[cfg(test)]
mod tests {
    use oclank_core::redact::Redactor;

    use super::{fit_unit, fitting_prefix, withheld};
    use crate::row::Row;

    #[test]
    fn a_prefix_stops_before_the_first_grapheme_that_does_not_fit() {
        assert_eq!(fitting_prefix("abc", 2), "ab");
        assert_eq!(fitting_prefix("a\u{754C}b", 2), "a");
        assert_eq!(fitting_prefix("abc", 9), "abc");
    }

    #[test]
    fn a_unit_whose_wrapped_form_spells_a_value_is_withheld() {
        let mut redactor = Redactor::new();
        assert_eq!(redactor.add_known_value("abcdefgh"), Ok(()));
        let unit = [Row::plain("ab cdefgh")];
        assert_eq!(fit_unit(&unit, 20, &redactor).unwrap().len(), 1);
        assert_eq!(
            fit_unit(&unit, 20, &redactor).unwrap()[0].to_string(),
            "ab cdefgh"
        );
        let mut known = Redactor::new();
        assert_eq!(known.add_known_value("ab\ncdefgh"), Ok(()));
        assert_eq!(fit_unit(&unit, 6, &known), None);
        assert_eq!(withheld(2)[0].to_string(), "!");
        assert_eq!(withheld(0).len(), 0);
    }
}
