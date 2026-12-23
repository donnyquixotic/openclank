//! The colours the interface draws its roles in: the terminal's own palette,
//! or a dark or a light one, which `auto` picks from the background the
//! terminal gave at start. A preset's colours are 24-bit where `COLORTERM` says the
//! terminal takes them and the nearest of 256 otherwise, and your
//! `[colors]` recolour roles on top. In the dark and light ones the working
//! mark fades from their working colour to a faint one and back, and bold
//! text without a colour of its own takes their text colour, so a
//! terminal's bold colour can't. The background is set only behind your
//! messages, in the dark and light ones, and `NO_COLOR` still wins.

use std::collections::BTreeMap;
use std::env;
use std::sync::{PoisonError, RwLock};

use ratatui::style::{Color, Modifier, Style};

use crate::mark;

/// The `theme` setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// Dark or light as the terminal's background is, or the terminal's
    /// own colours when it doesn't say.
    #[default]
    Auto,
    /// OpenClank's colours for a dark background.
    Dark,
    /// OpenClank's colours for a light background.
    Light,
    /// The terminal's own colours, as its profile sets them.
    Terminal,
}

/// What a colour says in the interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// What ended well: a finished step's mark.
    Finished,
    /// A working mark, which in the dark and light themes fades toward a
    /// faint colour and back.
    Working,
    /// What waits on you, and a missing sandbox.
    NeedsYou,
    /// What failed, and errors.
    Failed,
    /// What reads as secondary: hints, waiting marks, the rule.
    Dim,
    /// Headings and inline code in a reply.
    Accent,
    /// A diff's added lines.
    Added,
    /// A diff's removed lines.
    Removed,
}

/// A colour as `[colors]` gives it, `#rrggbb`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(u8, u8, u8);

impl Rgb {
    /// `#rrggbb` read, or `None`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6)?;
        let part = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
        Some(Self(part(0)?, part(2)?, part(4)?))
    }
}

/// The roles your `[colors]` recolour.
pub type Overrides = BTreeMap<Role, Rgb>;

/// The palette roles are drawn in.
#[derive(Clone, Debug, Default)]
struct Palette {
    theme: Theme,
    /// The terminal's background, as it answered at start; `None` when it
    /// didn't.
    background: Option<Rgb>,
    overrides: Overrides,
    truecolor: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Preset {
    Dark,
    Light,
}

impl Palette {
    /// The preset `theme` draws in now; `None` for the terminal's own
    /// colours.
    fn preset(&self) -> Option<Preset> {
        match self.theme {
            Theme::Dark => Some(Preset::Dark),
            Theme::Light => Some(Preset::Light),
            Theme::Terminal => None,
            Theme::Auto => self.background.map(|Rgb(red, green, blue)| {
                // Rec. 709 luma, against half of its most.
                let luma = 2126 * u32::from(red) + 7152 * u32::from(green) + 722 * u32::from(blue);
                if luma > 1_275_000 {
                    Preset::Light
                } else {
                    Preset::Dark
                }
            }),
        }
    }
}

static PALETTE: RwLock<Option<Palette>> = RwLock::new(None);

/// Draws in `theme`, with `overrides` on top, from now on.
pub fn use_theme(theme: Theme, overrides: Overrides) {
    let truecolor =
        env::var("COLORTERM").is_ok_and(|depth| depth == "truecolor" || depth == "24bit");
    let mut palette = PALETTE.write().unwrap_or_else(PoisonError::into_inner);
    let background = palette.as_ref().and_then(|palette| palette.background);
    *palette = Some(Palette {
        theme,
        background,
        overrides,
        truecolor,
    });
}

/// Switches to `theme`, keeping the overrides and the background.
pub(crate) fn switch(theme: Theme) {
    let mut palette = PALETTE.write().unwrap_or_else(PoisonError::into_inner);
    palette.get_or_insert_with(Palette::default).theme = theme;
}

/// Whether the terminal is asked for its background at start: by `auto`,
/// to pick dark or light, and by `dark` and `light`, to shade your
/// messages; `terminal`, switched from later, has none and `auto` then
/// draws in the terminal's own colours.
pub(crate) fn asks_background() -> bool {
    with_palette(|palette| palette.theme != Theme::Terminal)
}

/// Records the terminal's `background`, as it answered at start, for
/// `auto`.
pub(crate) fn set_background(background: Option<Rgb>) {
    let mut palette = PALETTE.write().unwrap_or_else(PoisonError::into_inner);
    palette.get_or_insert_with(Palette::default).background = background;
}

/// What `read` makes of the palette, the default one until a theme is set.
fn with_palette<T>(read: impl FnOnce(&Palette) -> T) -> T {
    let palette = PALETTE.read().unwrap_or_else(PoisonError::into_inner);
    match palette.as_ref() {
        Some(palette) => read(palette),
        None => read(&Palette::default()),
    }
}

/// How `role` is drawn now.
pub(crate) fn style(role: Role) -> Style {
    let dim = Style::new().add_modifier(Modifier::DIM);
    if role == Role::Dim && !mark::colored() {
        return dim;
    }
    let (chosen, truecolor) = with_palette(|palette| {
        let chosen = palette
            .overrides
            .get(&role)
            .copied()
            .or_else(|| palette.preset().map(|preset| preset_colour(preset, role)));
        (chosen, palette.truecolor)
    });
    match chosen {
        Some(rgb) => Style::new().fg(depth(rgb, truecolor)),
        None if role == Role::Dim => dim,
        None if role == Role::Working => Style::new(),
        None => Style::new().fg(terminal_colour(role)),
    }
}

/// The terminal's own colour for `role`, as before themes.
const fn terminal_colour(role: Role) -> Color {
    match role {
        Role::Finished | Role::Added => Color::Green,
        Role::NeedsYou => Color::Yellow,
        Role::Failed | Role::Removed => Color::Red,
        Role::Accent => Color::Cyan,
        Role::Dim | Role::Working => Color::Reset,
    }
}

const fn preset_colour(preset: Preset, role: Role) -> Rgb {
    match (preset, role) {
        (Preset::Dark, Role::Working) => Rgb(0xd4, 0xd4, 0xd4),
        (Preset::Dark, Role::Finished | Role::Added) => Rgb(0x3f, 0xb9, 0x50),
        (Preset::Dark, Role::NeedsYou) => Rgb(0xd2, 0x99, 0x22),
        (Preset::Dark, Role::Failed | Role::Removed) => Rgb(0xf8, 0x51, 0x49),
        (Preset::Dark, Role::Dim) => Rgb(0x8a, 0x8a, 0x8a),
        (Preset::Dark, Role::Accent) => Rgb(0x61, 0xaf, 0xef),
        (Preset::Light, Role::Working) => Rgb(0x1e, 0x1e, 0x1e),
        (Preset::Light, Role::Finished | Role::Added) => Rgb(0x1a, 0x7f, 0x37),
        (Preset::Light, Role::NeedsYou) => Rgb(0x9a, 0x67, 0x00),
        (Preset::Light, Role::Failed | Role::Removed) => Rgb(0xd1, 0x24, 0x2f),
        (Preset::Light, Role::Dim) => Rgb(0x6e, 0x6e, 0x6e),
        (Preset::Light, Role::Accent) => Rgb(0x00, 0x66, 0xaa),
    }
}

/// How far toward its faint colour the working mark is, in thousandths, in
/// each 100 ms of its two seconds: Codex's curve, at full colour for most of
/// them and faint around the middle.
const FADE: [u32; 20] = [
    0, 0, 0, 0, 0, 6, 158, 453, 768, 970, 976, 781, 469, 169, 9, 0, 0, 0, 0, 0,
];

/// The colour the working mark fades to: nine-tenths of the way from the
/// preset's working colour to its background.
const fn faint(preset: Preset) -> Rgb {
    match preset {
        Preset::Dark => Rgb(0x30, 0x30, 0x30),
        Preset::Light => Rgb(0xe8, 0xe8, 0xe8),
    }
}

/// The working mark's style in its `tenth` 100 ms of running, in the dark
/// and light themes, where it fades; `None` where it can't, in the
/// terminal's own colours and without colour.
pub(crate) fn working_fade(tenth: u64) -> Option<Style> {
    if !mark::colored() {
        return None;
    }
    with_palette(|palette| {
        let preset = palette.preset()?;
        let colour = palette
            .overrides
            .get(&Role::Working)
            .copied()
            .unwrap_or_else(|| preset_colour(preset, Role::Working));
        Some(fade(preset, colour, palette.truecolor, tenth))
    })
}

/// `colour`, `preset`'s working colour or yours, faded as [`FADE`] says
/// for its `tenth` 100 ms, at the depth `truecolor` says, and bold.
fn fade(preset: Preset, colour: Rgb, truecolor: bool, tenth: u64) -> Style {
    let share = FADE[usize::try_from(tenth % 20).unwrap_or(0)];
    let faded = blend(colour, faint(preset), share);
    Style::new()
        .fg(depth(faded, truecolor))
        .add_modifier(Modifier::BOLD)
}

/// `share` thousandths of the way from `from` to `to`.
fn blend(Rgb(red, green, blue): Rgb, Rgb(to_red, to_green, to_blue): Rgb, share: u32) -> Rgb {
    let mix = |from: u8, to: u8| {
        let (from, to) = (u32::from(from), u32::from(to));
        let mixed = if to > from {
            from + ((to - from) * share + 500) / 1000
        } else {
            from - ((from - to) * share + 500) / 1000
        };
        u8::try_from(mixed).unwrap_or(u8::MAX)
    };
    Rgb(mix(red, to_red), mix(green, to_green), mix(blue, to_blue))
}

/// What your messages are painted in, as Codex paints them: a shade of the
/// terminal's background, or of the theme's own when the terminal didn't
/// say, with the theme's text colour; `None` in the terminal's colours or
/// none.
pub(crate) fn message_fill() -> Option<Style> {
    if !mark::colored() {
        return None;
    }
    with_palette(|palette| {
        let preset = palette.preset()?;
        let (theirs, toward, share) = match preset {
            Preset::Dark => (Rgb(0x1e, 0x1e, 0x1e), Rgb(0xff, 0xff, 0xff), 160),
            Preset::Light => (Rgb(0xff, 0xff, 0xff), Rgb(0, 0, 0), 20),
        };
        let under = palette.background.unwrap_or(theirs);
        // The working mark is drawn in the theme's text colour.
        let text = preset_colour(preset, Role::Working);
        Some(
            Style::new()
                .bg(depth(blend(under, toward, share), palette.truecolor))
                .fg(depth(text, palette.truecolor)),
        )
    })
}

/// The colour bold text without one of its own is drawn in: the dark or
/// light theme's text colour, so a terminal's bold colour can't take it;
/// `None` in the terminal's own colours or none.
pub(crate) fn bold_text() -> Option<Color> {
    with_palette(|palette| {
        let preset = palette.preset().filter(|_| mark::colored())?;
        Some(depth(
            preset_colour(preset, Role::Working),
            palette.truecolor,
        ))
    })
}

/// The levels of each part in the 256 colours' cube.
const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// `rgb` as the terminal takes it: itself, or the nearest of the 256
/// colours' cube and greys, past the sixteen a profile can redefine.
fn depth(Rgb(red, green, blue): Rgb, truecolor: bool) -> Color {
    if truecolor {
        return Color::Rgb(red, green, blue);
    }
    let distance = |(r, g, b): (u8, u8, u8)| {
        [(r, red), (g, green), (b, blue)]
            .iter()
            .map(|&(one, other)| u32::from(one.abs_diff(other)).pow(2))
            .sum::<u32>()
    };
    let cube = (0..216u8).map(|index| {
        let level = |at: u8| LEVELS[usize::from(at)];
        (
            16 + index,
            (level(index / 36), level(index / 6 % 6), level(index % 6)),
        )
    });
    let greys = (0..24u8).map(|step| (232 + step, (8 + 10 * step, 8 + 10 * step, 8 + 10 * step)));
    let nearest = cube
        .chain(greys)
        .min_by_key(|&(_, colour)| distance(colour))
        .map_or(16, |(index, _)| index);
    Color::Indexed(nearest)
}

/// The background an OSC 11 `reply` names, `rgb:` with one to four hex
/// digits a part, ended by BEL or ST. Windows consoles aren't asked.
#[cfg(any(unix, test))]
pub(crate) fn background_in(reply: &str) -> Option<Rgb> {
    let rest = &reply[reply.find("]11;")? + 4..];
    let body = rest.split(['\u{7}', '\u{1b}']).next()?;
    let parts = body
        .strip_prefix("rgb:")
        .or_else(|| body.strip_prefix("rgba:"))?;
    let mut parts = parts.split('/').map(|part| {
        let value = u32::from_str_radix(part, 16).ok()?;
        let most = 16u32.checked_pow(u32::try_from(part.len()).ok()?)? - 1;
        (1..=4)
            .contains(&part.len())
            .then(|| u8::try_from(value * 255 / most).ok())
            .flatten()
    });
    Some(Rgb(parts.next()??, parts.next()??, parts.next()??))
}

#[cfg(test)]
mod tests;
