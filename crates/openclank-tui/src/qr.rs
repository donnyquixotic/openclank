//! The QR code that pairs a phone, drawn dark on white in explicit colours
//! whatever the theme, inside a white quiet zone, two modules to a cell with
//! half blocks; a screen too narrow for it shows the link instead.

use qrcode::{Color as Module, QrCode};
use ratatui::style::{Color, Style};

use crate::row::Row;

/// The quiet zone's width, in modules, on each side.
const QUIET: usize = 4;

/// Black and white from the 256-colour cube, which a theme doesn't change.
const DARK: Color = Color::Indexed(16);
const LIGHT: Color = Color::Indexed(231);

/// The rows that draw `link` as a QR code with the line that says to scan
/// it; on a screen narrower than the code, the link as text.
pub(crate) fn rows(link: &str) -> Vec<Row> {
    let instead = vec![Row::plain(&format!(
        "Open this on your phone to pair it: {link}"
    ))];
    let Ok(code) = QrCode::new(link) else {
        return instead;
    };
    let side = code.width() + 2 * QUIET;
    let Ok(needed) = u16::try_from(side) else {
        return instead;
    };
    let dark = |x: usize, y: usize| {
        let inside = QUIET..side - QUIET;
        inside.contains(&x) && inside.contains(&y) && code[(x - QUIET, y - QUIET)] == Module::Dark
    };
    let colour = |dark: bool| if dark { DARK } else { LIGHT };
    let mut rows = Vec::with_capacity(side / 2 + 2);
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
        let shown_instead = if y == 0 { instead.clone() } else { Vec::new() };
        rows.push(row.needing(needed, shown_instead));
    }
    rows.push(
        Row::plain("Scan this with your phone's camera to pair it.").needing(needed, Vec::new()),
    );
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::draw;

    const LINK: &str = "https://phone.example.com/#00112233445566778899aabbccddeeff.0011223344556677889900112233445566778899001122334455667788990011.ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";

    #[test]
    fn a_wide_screen_draws_the_code_dark_on_white_in_a_white_quiet_zone_two_modules_a_cell() {
        let rows = rows(LINK);
        let code = QrCode::new(LINK).unwrap();
        let side = code.width() + 2 * QUIET;
        assert_eq!(rows.len(), side.div_ceil(2) + 1, "half the modules' height");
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
        assert!(
            !buffer
                .content
                .iter()
                .any(|cell| cell.symbol().contains("pair it:")),
            "no link on a wide screen"
        );
    }

    #[test]
    fn a_narrow_screen_shows_the_link_as_text_instead() {
        let rows = rows(LINK);
        let lines: Vec<String> = rows
            .iter()
            .flat_map(|row| row.wrap(40))
            .map(|line| line.to_string())
            .collect();
        let text = lines.concat();
        assert!(
            text.starts_with("Open this on your phone to pair it:"),
            "{text}"
        );
        assert!(text.contains("ffeeddccbbaa9988"), "{text}");
        assert!(!text.contains('▀'), "{text}");
    }
}
