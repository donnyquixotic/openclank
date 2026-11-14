//! Completeness tracks actual rendering transformations rather than replacement glyphs.

use super::*;
use ratatui::buffer::CellWidth;
use unicode_segmentation::UnicodeSegmentation;

#[test]
fn sanitization_marks_controls_formatting_zero_width_and_tabs_as_incomplete() {
    for text in ["a\u{202e}b", "a\u{200b}b", "\u{301}", "a\tb", "a\u{1b}b"] {
        let row = Row::plain(text);
        assert!(!row.wrap_checked(80).complete, "{text:?}");
    }
    assert!(Row::plain("a�b").wrap_checked(80).complete);
}

#[test]
fn an_unfit_grapheme_is_incomplete_only_at_widths_that_cannot_hold_it() {
    let row = Row::plain("界");
    let narrow = row.wrap_checked(1);
    assert_eq!(texts(&narrow.lines), ["�"]);
    assert!(!narrow.complete);
    let wide = row.wrap_checked(2);
    assert_eq!(texts(&wide.lines), ["界"]);
    assert!(wide.complete);
}

#[test]
fn literal_wrapping_keeps_spaces_and_all_original_characters() {
    for text in [
        "the quick brown fox",
        "ab cd",
        "a  b ",
        " abc界",
        "a 界界 b界 ハﾞx  y",
        "  lead  and   gaps 👨‍👩 end",
    ] {
        let mut row = Row::literal();
        row.push(text, Style::new());
        for width in 1..=20 {
            let fitted = row.wrap_checked(width);
            let fits = text
                .graphemes(true)
                .all(|grapheme| grapheme.cell_width() <= width);
            assert_eq!(fitted.complete, fits, "{text:?} at {width}");
            if fits {
                assert_eq!(texts(&fitted.lines).concat(), text, "at {width}");
            }
        }
    }
    for text in ["a b", "ab cd"] {
        assert!(!Row::plain(text).wrap_checked(2).complete);
    }
}

#[test]
fn prefix_clipping_is_incomplete_only_when_the_clipped_prefix_is_drawn() {
    let lead = Row::new(vec![Span::raw("1234. ")], vec![]);
    assert!(!lead.wrap_checked(3).complete);
    assert!(lead.wrap_checked(8).complete);
    let mut hang = Row::new(vec![], vec![Span::raw("1234. ")]);
    hang.push("a", Style::new());
    assert!(hang.wrap_checked(3).complete);
    hang.push("bcdef", Style::new());
    assert!(!hang.wrap_checked(3).complete);
}
