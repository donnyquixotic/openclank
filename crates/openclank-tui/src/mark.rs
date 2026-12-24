//! OpenClank's own marks for what a step, a list item or the session is
//! doing, and the selector and separators drawn around them: in Unicode,
//! or in plain ASCII for a terminal without a UTF-8 locale, and in the
//! terminal's own colors unless `NO_COLOR` turns color off. Model text,
//! file names and the user's input never pass through here, so they keep
//! their Unicode.

use crate::theme::{self, Role};
use std::sync::atomic::{AtomicBool, Ordering};

use std::time::Duration;

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

/// Whether the plain forms are drawn.
static PLAIN: AtomicBool = AtomicBool::new(false);

/// Whether the selector alone is drawn in its plain form.
static PLAIN_SELECTOR: AtomicBool = AtomicBool::new(false);

/// Whether color is drawn.
static COLOR: AtomicBool = AtomicBool::new(true);

/// Draws the marks and separators in their plain ASCII forms from now on,
/// for a terminal whose locale isn't UTF-8.
pub fn use_plain_forms() {
    PLAIN.store(true, Ordering::Relaxed);
}

/// Draws the selector as `>` from now on, for a terminal whose font has every
/// other mark but not `❯`.
pub fn use_plain_selector() {
    PLAIN_SELECTOR.store(true, Ordering::Relaxed);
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
    /// ●, which fades in the dark and light themes and pulses elsewhere.
    Working,
    /// ●, green.
    Finished,
    /// ●, yellow.
    NeedsYou,
    /// ●, red.
    Failed,
    /// ●, dim.
    Stopped,
    /// ●, in the working colour, still: a step as it starts, since
    /// scrollback can't be redrawn once it ends, and what runs above the
    /// input while the status line's mark moves.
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
            Self::Working => theme::style(Role::Working).add_modifier(Modifier::BOLD),
            Self::Finished => theme::style(Role::Finished),
            Self::NeedsYou => theme::style(Role::NeedsYou),
            Self::Failed => theme::style(Role::Failed),
            Self::Step => theme::style(Role::Working),
        }
    }

    /// The mark and a space, as the lead of a row.
    pub(crate) fn lead(self) -> Vec<Span<'static>> {
        vec![Span::styled(format!("{} ", self.glyph()), self.style())]
    }
}

/// The working mark's style once its work has run for `time`: fading in
/// steps of 100 ms in the dark and light themes, or else bold and dim by
/// turns each second. Every working mark on the screen takes the same time,
/// so all of them move in step.
pub(crate) fn working_at(time: Duration) -> Style {
    let fade = (!plain())
        .then(|| theme::working_fade(tenths(time)))
        .flatten();
    let pulse = if time.as_secs().is_multiple_of(2) {
        Modifier::BOLD
    } else {
        Modifier::DIM
    };
    fade.unwrap_or_else(|| Style::new().add_modifier(pulse))
}

/// The working mark's step once its work has run for `time`, which changes
/// when the mark does: each 100 ms where it fades, each second where it
/// pulses.
pub(crate) fn working_step(time: Duration) -> u64 {
    if !plain() && theme::working_fade(0).is_some() {
        tenths(time)
    } else {
        time.as_secs()
    }
}

/// The whole tenths of a second in `time`.
fn tenths(time: Duration) -> u64 {
    u64::try_from(time.as_millis() / 100).unwrap_or(u64::MAX)
}

/// What marks a value in force, such as the current model, and a space.
pub(crate) fn in_force() -> &'static str {
    if plain() { "* " } else { "● " }
}

/// What starts the first row of a call's result, pointing back up at the
/// call; a space in the plain forms, which leaves the indent alone.
pub(crate) fn corner() -> &'static str {
    if plain() { " " } else { "└" }
}

/// What marks the row Enter acts on, and starts the user's input.
pub(crate) fn selector() -> &'static str {
    if plain() || PLAIN_SELECTOR.load(Ordering::Relaxed) {
        "> "
    } else {
        "❯ "
    }
}

/// OpenClank's name as its wordmark sets it in a terminal, in lowercase like
/// the command and by weight alone: "open" in the normal weight and "clank"
/// in bold, bold without color too, since weight isn't color, and unstyled
/// in the plain forms.
pub(crate) fn wordmark() -> [(&'static str, Style); 2] {
    let clank = if plain() {
        Style::new()
    } else {
        Style::new().add_modifier(Modifier::BOLD)
    };
    [("open", Style::new()), ("clank", clank)]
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

/// The left and right arrow keys, as a keys line names them.
pub(crate) fn arrows_sideways() -> &'static str {
    if plain() { "Left/Right" } else { "←→" }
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
        assert_eq!(Mark::Finished.glyph(), "●");
        use_plain_forms();
        let plain = [
            Mark::Waiting.glyph(),
            Mark::Working.glyph(),
            Mark::Failed.glyph(),
            selector(),
            separator(),
            ellipsis(),
            rule(),
            arrows(),
            down(),
        ];
        assert_eq!(
            plain,
            ["o", "*", "*", "> ", " | ", "...", "-", "Up/Down", "v"]
        );
        // Even in a fading theme, the plain forms pulse.
        theme::use_theme(theme::Theme::Dark, theme::Overrides::new());
        assert_pulses();
    }

    #[test]
    fn the_plain_selector_changes_no_other_mark() {
        use_plain_selector();
        assert_eq!(
            [selector(), Mark::Waiting.glyph(), separator(), ellipsis()],
            ["> ", "○", " · ", "…"]
        );
    }

    /// Asserts that the working mark is bold in one second and dim in the
    /// next, uncoloured, and steps once a second.
    fn assert_pulses() {
        let at = |millis| working_at(Duration::from_millis(millis));
        assert!(at(4_000).add_modifier.contains(Modifier::BOLD));
        assert!(at(5_000).add_modifier.contains(Modifier::DIM));
        assert_eq!(at(4_000), at(4_900));
        assert_eq!(at(4_000).fg, None);
        assert_eq!(working_step(Duration::from_millis(4_900)), 4);
    }

    #[test]
    fn in_the_terminal_theme_the_working_mark_pulses_once_a_second() {
        theme::use_theme(theme::Theme::Terminal, theme::Overrides::new());
        assert_pulses();
    }

    #[test]
    fn without_color_the_working_mark_pulses_in_a_fading_theme_too() {
        theme::use_theme(theme::Theme::Dark, theme::Overrides::new());
        use_no_color();
        assert_pulses();
    }

    #[test]
    fn in_the_dark_theme_the_working_mark_fades_and_steps_each_100_ms() {
        theme::use_theme(theme::Theme::Dark, theme::Overrides::new());
        let at = |millis| working_at(Duration::from_millis(millis));
        assert_ne!(at(0).fg, at(1_000).fg);
        assert_eq!(at(0), at(2_000));
        assert_eq!(working_step(Duration::from_millis(1_250)), 12);
    }

    #[test]
    fn a_working_mark_has_a_finished_ones_shape_and_only_its_fade_differs() {
        theme::use_theme(theme::Theme::Dark, theme::Overrides::new());
        assert_eq!(Mark::Working.glyph(), Mark::Finished.glyph());
        for tenth in 0..=20_u32 {
            let style = working_at(Duration::from_millis(100) * tenth);
            assert_eq!(Some(style), theme::working_fade(tenth.into()));
            assert_ne!(style, Mark::Finished.style());
        }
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
        assert_eq!(Mark::Step.style(), Style::new());
    }
}
