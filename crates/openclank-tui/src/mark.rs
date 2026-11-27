//! OpenClank's own marks for what a step, a list item or the session is
//! doing, and the selector and separators drawn around them: in Unicode,
//! or in plain ASCII for a terminal without a UTF-8 locale, and in the
//! terminal's own colors unless `NO_COLOR` turns color off. Model text,
//! file names and the user's input never pass through here, so they keep
//! their Unicode.

use crate::theme::{self, Role};
use std::sync::atomic::{AtomicBool, Ordering};

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

/// Whether the plain forms are drawn.
static PLAIN: AtomicBool = AtomicBool::new(false);

/// Whether color is drawn.
static COLOR: AtomicBool = AtomicBool::new(true);

/// Draws the marks and separators in their plain ASCII forms from now on,
/// for a terminal whose locale isn't UTF-8.
pub fn use_plain_forms() {
    PLAIN.store(true, Ordering::Relaxed);
}

/// Draws no color from now on, as `NO_COLOR` asks.
pub fn use_no_color() {
    COLOR.store(false, Ordering::Relaxed);
}

/// Whether color is drawn.
pub(crate) fn colored() -> bool {
    COLOR.load(Ordering::Relaxed)
}

fn plain() -> bool {
    PLAIN.load(Ordering::Relaxed)
}

/// A state's mark. Without color, the word or time beside it tells the
/// states apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    /// Not begun, or queued: ○, dim.
    Waiting,
    /// ●, bold.
    Working,
    /// ●, green.
    Finished,
    /// ●, yellow.
    NeedsYou,
    /// ●, red.
    Failed,
    /// ●, dim.
    Stopped,
    /// A step as it starts: ●, uncolored, since scrollback can't be
    /// redrawn once it ends.
    Step,
}

impl Mark {
    /// The mark alone.
    pub(crate) fn glyph(self) -> &'static str {
        match (self, plain()) {
            (Self::Waiting, false) => "○",
            (Self::Waiting, true) => "o",
            (_, false) => "●",
            (_, true) => "*",
        }
    }

    pub(crate) fn style(self) -> Style {
        match self {
            Self::Waiting | Self::Stopped => theme::style(Role::Dim),
            Self::Working => Style::new().add_modifier(Modifier::BOLD),
            Self::Finished => theme::style(Role::Finished),
            Self::NeedsYou => theme::style(Role::NeedsYou),
            Self::Failed => theme::style(Role::Failed),
            Self::Step => Style::new(),
        }
    }

    /// The mark and a space, as the lead of a row.
    pub(crate) fn lead(self) -> Vec<Span<'static>> {
        vec![Span::styled(format!("{} ", self.glyph()), self.style())]
    }
}

/// The working mark's style in its `second` of running: bold and dim by
/// turns, so it moves once a second.
pub(crate) fn working_at(second: u64) -> Style {
    if second.is_multiple_of(2) {
        Mark::Working.style()
    } else {
        Style::new().add_modifier(Modifier::DIM)
    }
}

/// What marks a value in force, such as the current model, and a space.
pub(crate) fn in_force() -> &'static str {
    if plain() { "* " } else { "● " }
}

/// What marks the row Enter acts on, and starts the user's input.
pub(crate) fn selector() -> &'static str {
    if plain() { "> " } else { "❯ " }
}

/// OpenClank's name as its wordmark sets it, by weight alone: "Open" in the
/// normal weight and "Clank" in bold, bold without color too, since weight
/// isn't color, and unstyled in the plain forms.
pub(crate) fn wordmark() -> [(&'static str, Style); 2] {
    let clank = if plain() {
        Style::new()
    } else {
        Style::new().add_modifier(Modifier::BOLD)
    };
    [("Open", Style::new()), ("Clank", clank)]
}

/// What separates the parts of a line OpenClank writes.
pub(crate) fn separator() -> &'static str {
    if plain() { " | " } else { " · " }
}

/// What ends a line OpenClank cut short.
pub(crate) fn ellipsis() -> &'static str {
    if plain() { "..." } else { "…" }
}

/// The arrow keys, as a list's keys line names them.
pub(crate) fn arrows() -> &'static str {
    if plain() { "Up/Down" } else { "↑↓" }
}

/// What points down to the newest output.
pub(crate) fn down() -> &'static str {
    if plain() { "v" } else { "↓" }
}

/// One cell of the rule above the input.
pub(crate) fn rule() -> &'static str {
    if plain() { "-" } else { "─" }
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color;

    use super::*;

    #[test]
    fn the_plain_forms_are_ascii() {
        let unicode = [
            Mark::Waiting.glyph(),
            Mark::Working.glyph(),
            selector(),
            separator(),
            ellipsis(),
            rule(),
            arrows(),
            down(),
        ];
        assert_eq!(unicode, ["○", "●", "❯ ", " · ", "…", "─", "↑↓", "↓"]);
        use_plain_forms();
        let plain = [
            Mark::Waiting.glyph(),
            Mark::Failed.glyph(),
            selector(),
            separator(),
            ellipsis(),
            rule(),
            arrows(),
            down(),
        ];
        assert_eq!(plain, ["o", "*", "> ", " | ", "...", "-", "Up/Down", "v"]);
    }

    #[test]
    fn each_state_has_its_own_color_and_waiting_is_dim() {
        let colors = [Mark::Finished, Mark::NeedsYou, Mark::Failed].map(|mark| mark.style().fg);
        assert_eq!(
            colors,
            [Some(Color::Green), Some(Color::Yellow), Some(Color::Red)]
        );
        assert!(Mark::Waiting.style().add_modifier.contains(Modifier::DIM));
        assert!(Mark::Stopped.style().add_modifier.contains(Modifier::DIM));
        assert!(Mark::Working.style().add_modifier.contains(Modifier::BOLD));
        assert_eq!(working_at(4), Mark::Working.style());
        assert!(working_at(5).add_modifier.contains(Modifier::DIM));
        assert_eq!(Mark::Step.style(), Style::new());
    }
}
