//! How the page paints a row of the screen: a span for each run of text in
//! one style, its colors and modifiers as CSS, the terminal's numbered
//! colors as xterm draws them.

use std::fmt::Write as _;

use openclank_noise::{Color, Style, update};
use wasm_bindgen::JsCast as _;
use web_sys::{Document, Element, HtmlElement};

use crate::grid::Run;

/// Writes `runs` into `row`: a span for each, a wide symbol two cells
/// across.
pub(crate) fn row(document: &Document, row: &Element, runs: &[Run]) {
    row.set_text_content(None);
    for run in runs {
        let Some(span) = document
            .create_element("span")
            .ok()
            .and_then(|span| span.dyn_into::<HtmlElement>().ok())
        else {
            continue;
        };
        span.set_text_content(Some(&run.text));
        if run.wide {
            span.set_class_name("wide");
        }
        // Through the element's style, which the page's security policy
        // allows where it refuses a style attribute.
        span.style().set_css_text(&css(run.style));
        let _ = row.append_child(&span);
    }
}

/// How `style` is drawn, as CSS: reversed swaps the colors, the page's own
/// standing in for a default.
fn css(style: Style) -> String {
    let (mut foreground, mut background) = (color(style.foreground), color(style.background));
    if style.modifiers & update::REVERSED != 0 {
        (foreground, background) = (
            Some(background.unwrap_or_else(|| "var(--background)".to_owned())),
            Some(foreground.unwrap_or_else(|| "var(--foreground)".to_owned())),
        );
    }
    let mut rules = String::new();
    if let Some(foreground) = foreground {
        let _ = write!(rules, "color:{foreground};");
    }
    if let Some(background) = background {
        let _ = write!(rules, "background:{background};");
    }
    for (bit, rule) in [
        (update::BOLD, "font-weight:bold;"),
        (update::DIM, "opacity:.6;"),
        (update::ITALIC, "font-style:italic;"),
        (update::UNDERLINED, "text-decoration:underline;"),
        (update::CROSSED_OUT, "text-decoration:line-through;"),
    ] {
        if style.modifiers & bit != 0 {
            rules.push_str(rule);
        }
    }
    rules
}

/// `color` as CSS; `None` for the page's own.
fn color(color: Color) -> Option<String> {
    match color {
        Color::Default => None,
        Color::Indexed(index) => Some(indexed(index)),
        Color::Rgb(red, green, blue) => Some(format!("rgb({red},{green},{blue})")),
    }
}

/// The colors a terminal numbers 0 to 15, as xterm draws them.
const NAMED: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (205, 0, 0),
    (0, 205, 0),
    (205, 205, 0),
    (0, 0, 238),
    (205, 0, 205),
    (0, 205, 205),
    (229, 229, 229),
    (127, 127, 127),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (92, 92, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

/// The terminal's color `index` as CSS: the named sixteen, then the 6×6×6
/// cube, then 24 grays.
fn indexed(index: u8) -> String {
    let level = |step: u8| if step == 0 { 0 } else { 55 + 40 * step };
    let (red, green, blue) = match index {
        0..=15 => NAMED[usize::from(index)],
        16..=231 => {
            let cube = index - 16;
            (level(cube / 36), level(cube / 6 % 6), level(cube % 6))
        }
        232..=255 => {
            let gray = 8 + 10 * (index - 232);
            (gray, gray, gray)
        }
    };
    format!("rgb({red},{green},{blue})")
}
