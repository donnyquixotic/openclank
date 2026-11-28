//! The QR code that pairs a phone, drawn dark on white in explicit colours
//! whatever the theme, inside a white quiet zone, two modules to a cell with
//! half blocks, with the link written under it; a screen too narrow for the
//! code shows the link alone.

use qrcode::{Color as Module, QrCode};
use ratatui::style::{Color, Style};

use crate::row::Row;

/// The quiet zone's width, in modules, on each side.
const QUIET: usize = 4;

/// Black and white from the 256-colour cube, which a theme doesn't change.
const DARK: Color = Color::Indexed(16);
const LIGHT: Color = Color::Indexed(231);

/// The rows that draw `link` as a QR code, the line that says to scan it,
/// and the link written out; on a screen narrower than the code, the link
/// alone.
pub(crate) fn rows(link: &str) -> Vec<Row> {
    let mut rows = code(link);
    rows.push(Row::plain(&format!(
        "Open this on your phone to pair it: {link}"
    )));
    rows
}

/// The code's rows and the line that says to scan it, each drawn only where
/// the code fits; none for a link no code holds.
fn code(link: &str) -> Vec<Row> {
    let Ok(code) = QrCode::new(link) else {
        return Vec::new();
    };
    let side = code.width() + 2 * QUIET;
    let Ok(needed) = u16::try_from(side) else {
        return Vec::new();
    };
    let dark = |x: usize, y: usize| {
        let inside = QUIET..side - QUIET;
        inside.contains(&x) && inside.contains(&y) && code[(x - QUIET, y - QUIET)] == Module::Dark
    };
    let colour = |dark: bool| if dark { DARK } else { LIGHT };
    let mut rows = Vec::with_capacity(side / 2 + 3);
    for y in (0..side).step_by(2) {
        let mut row = Row::default();
        // Each cell's upper half is row y, its lower half row y + 1, the
        // quiet zone's past the code's last row.
        let mut run = (String::new(), None);
        for x in 0..side {
            let style = Style::new()
                .fg(colour(dark(x, y)))
                .bg(colour(dark(x, y + 1)));
            if run.1 != Some(style) {
                if let (text, Some(style)) = &run {
                    row.push(text, *style);
                }
                run = (String::new(), Some(style));
            }
            run.0.push('▀');
        }
        if let (text, Some(style)) = &run {
            row.push(text, *style);
        }
        rows.push(row.needing(needed));
    }
    rows.push(Row::plain("Scan this with your phone's camera to pair it.").needing(needed));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::draw;

    const LINK: &str = "https://phone.example.com/#00112233445566778899aabbccddeeff.0011223344556677889900112233445566778899001122334455667788990011.ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";

    /// The rows as a screen `width` wide shows them, one string a line.
    fn shown(width: u16) -> Vec<String> {
        rows(LINK)
            .iter()
            .flat_map(|row| row.wrap(width))
            .map(|line| line.to_string())
            .collect()
    }

    #[test]
    fn a_wide_screen_draws_the_code_dark_on_white_in_a_white_quiet_zone_two_modules_a_cell() {
        let rows = rows(LINK);
        let code = QrCode::new(LINK).unwrap();
        let side = code.width() + 2 * QUIET;
        let buffer = draw(&rows, 120);
        let at =
            |x: usize, y: usize| &buffer[(u16::try_from(x).unwrap(), u16::try_from(y).unwrap())];
        for x in 0..side {
            assert_eq!(at(x, 0).symbol(), "▀");
            assert_eq!(
                (at(x, 0).fg, at(x, 0).bg),
                (LIGHT, LIGHT),
                "quiet zone at {x}"
            );
        }
        // The finder pattern's corner, the code's first module, is dark,
        // in the lower half of the cell that holds rows 4 and 5.
        assert_eq!((at(QUIET, 2).fg, at(QUIET, 2).bg), (DARK, DARK));
        assert_eq!((at(QUIET - 1, 2).fg, at(QUIET - 1, 2).bg), (LIGHT, LIGHT));
    }

    #[test]
    fn a_wide_screen_writes_the_link_under_the_code_and_a_narrow_one_shows_the_link_alone() {
        let side = QrCode::new(LINK).unwrap().width() + 2 * QUIET;
        let wide = shown(120);
        assert!(wide[0].starts_with('▀'), "{wide:?}");
        assert_eq!(
            wide[side.div_ceil(2)],
            "Scan this with your phone's camera to pair it."
        );
        let link = wide[side.div_ceil(2) + 1..].concat();
        assert!(
            link.starts_with("Open this on your phone to pair it:"),
            "{link}"
        );
        assert!(link.contains("https://phone.example.com/#0011"), "{link}");
        assert!(link.ends_with("ffeeddccbbaa99887766554433221100"), "{link}");

        let narrow = shown(40).concat();
        assert!(
            narrow.starts_with("Open this on your phone to pair it:"),
            "{narrow}"
        );
        assert!(
            narrow.ends_with("ffeeddccbbaa99887766554433221100"),
            "{narrow}"
        );
        assert!(
            !narrow.contains('▀') && !narrow.contains("Scan this"),
            "{narrow}"
        );
    }
}
