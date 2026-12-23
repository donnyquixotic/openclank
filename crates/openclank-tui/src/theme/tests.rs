use super::*;

#[test]
fn a_colour_is_written_as_six_hex_digits() {
    assert_eq!(Rgb::parse("#6abe78"), Some(Rgb(0x6a, 0xbe, 0x78)));
    for wrong in ["6abe78", "#6abe7", "#6abe7g", "#6abe780", "green"] {
        assert_eq!(Rgb::parse(wrong), None, "{wrong}");
    }
}

#[test]
fn an_osc_11_answer_names_the_background_with_either_ending() {
    assert_eq!(
        background_in("\u{1b}]11;rgb:1e1e/1e1e/2e2e\u{7}"),
        Some(Rgb(0x1e, 0x1e, 0x2e))
    );
    assert_eq!(
        background_in("\u{1b}]11;rgb:ff/ff/ff\u{1b}\\"),
        Some(Rgb(255, 255, 255))
    );
    assert_eq!(
        background_in("\u{1b}]11;rgb:f/0/8\u{7}"),
        Some(Rgb(255, 0, 136))
    );
    assert_eq!(background_in("\u{1b}[?1;2c"), None);
}

#[test]
fn auto_is_dark_or_light_by_the_background_and_the_terminals_own_without_one() {
    let at = |background| Palette {
        theme: Theme::Auto,
        background,
        ..Palette::default()
    };
    assert_eq!(at(Some(Rgb(0x1e, 0x1e, 0x2e))).preset(), Some(Preset::Dark));
    assert_eq!(
        at(Some(Rgb(0xfa, 0xfa, 0xf5))).preset(),
        Some(Preset::Light)
    );
    assert_eq!(at(None).preset(), None);
    let light = Palette {
        theme: Theme::Light,
        ..at(Some(Rgb(0, 0, 0)))
    };
    assert_eq!(light.preset(), Some(Preset::Light));
}

#[test]
fn without_24_bit_colour_a_preset_takes_the_nearest_of_the_256_past_the_sixteen() {
    assert_eq!(
        depth(Rgb(0x6a, 0xbe, 0x78), true),
        Color::Rgb(0x6a, 0xbe, 0x78)
    );
    // The cube's (95, 175, 135).
    assert_eq!(depth(Rgb(0x6a, 0xbe, 0x78), false), Color::Indexed(72));
    // A grey lands on the greys.
    assert_eq!(depth(Rgb(0x8a, 0x8a, 0x8a), false), Color::Indexed(245));
    assert_eq!(depth(Rgb(0, 0, 0), false), Color::Indexed(16));
}

#[test]
fn a_role_draws_in_its_preset_its_override_or_the_terminals_own_colour() {
    use_theme(Theme::Terminal, Overrides::new());
    assert_eq!(style(Role::Finished), Style::new().fg(Color::Green));
    assert_eq!(style(Role::Dim), Style::new().add_modifier(Modifier::DIM));
    let overrides = Overrides::from([(Role::NeedsYou, Rgb(0xff, 0x80, 0x00))]);
    use_theme(Theme::Dark, overrides);
    let Some(Color::Indexed(_) | Color::Rgb(..)) = style(Role::Dim).fg else {
        panic!("a dark dim is a colour");
    };
    assert_ne!(style(Role::Finished).fg, Some(Color::Green));
    let needs_you = style(Role::NeedsYou).fg;
    assert!(
        matches!(
            needs_you,
            Some(Color::Rgb(0xff, 0x80, 0x00) | Color::Indexed(208))
        ),
        "{needs_you:?}"
    );
    switch(Theme::Terminal);
    assert_eq!(
        style(Role::NeedsYou).fg,
        needs_you,
        "an override stays over another preset"
    );
    assert_eq!(style(Role::Failed), Style::new().fg(Color::Red));
}

/// The contrast between two colours, as WCAG 2 has it.
fn contrast(one: Rgb, other: Rgb) -> f64 {
    let luminance = |Rgb(red, green, blue): Rgb| {
        let linear = |part: u8| {
            let part = f64::from(part) / 255.0;
            if part <= 0.040_45 {
                part / 12.92
            } else {
                ((part + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue)
    };
    let (one, other) = (luminance(one), luminance(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

#[test]
fn a_presets_state_and_diff_colours_read_on_its_background_at_either_depth() {
    let white = Rgb(0xff, 0xff, 0xff);
    let black = Rgb(0x1e, 0x1e, 0x1e);
    let finished = [Role::Finished, Role::Added];
    let needs_you = [Role::NeedsYou; 2];
    let failed = [Role::Failed, Role::Removed];
    // Each with its contrast, and its stand-in among the 256.
    for (preset, background, roles, colour, reads, index, stand_in) in [
        (
            Preset::Light,
            white,
            finished,
            "#1a7f37",
            5.1,
            29,
            "#00875f",
        ),
        (
            Preset::Light,
            white,
            needs_you,
            "#9a6700",
            4.9,
            94,
            "#875f00",
        ),
        (Preset::Light, white, failed, "#d1242f", 5.2, 160, "#d70000"),
        (Preset::Dark, black, finished, "#3fb950", 6.6, 71, "#5faf5f"),
        (
            Preset::Dark,
            black,
            needs_you,
            "#d29922",
            6.6,
            172,
            "#d78700",
        ),
        (Preset::Dark, black, failed, "#f85149", 5.0, 203, "#ff5f5f"),
    ] {
        let colour = Rgb::parse(colour).unwrap();
        for role in roles {
            assert_eq!(preset_colour(preset, role), colour, "{preset:?} {role:?}");
        }
        assert!(
            (contrast(colour, background) - reads).abs() < 0.05,
            "{colour:?}"
        );
        assert_eq!(depth(colour, false), Color::Indexed(index), "{colour:?}");
        let stand_in = Rgb::parse(stand_in).unwrap();
        assert!(contrast(stand_in, background) >= 4.5, "{stand_in:?}");
    }
}

#[test]
fn the_working_mark_fades_from_its_colour_to_the_faint_one_and_back_in_two_seconds() {
    let grey = |level| Some(Color::Rgb(level, level, level));
    let dark = |tenth| {
        fade(
            Preset::Dark,
            preset_colour(Preset::Dark, Role::Working),
            true,
            tenth,
        )
        .fg
    };
    assert_eq!(
        [dark(0), dark(10), dark(19), dark(20)],
        [grey(0xd4), grey(52), grey(0xd4), grey(0xd4)]
    );
    let light = |tenth| {
        fade(
            Preset::Light,
            preset_colour(Preset::Light, Role::Working),
            true,
            tenth,
        )
        .fg
    };
    assert_eq!(
        [light(0), light(10), light(19)],
        [grey(0x1e), grey(227), grey(0x1e)]
    );
    // With 256 colours, the nearest of them.
    let coarse = fade(
        Preset::Dark,
        preset_colour(Preset::Dark, Role::Working),
        false,
        10,
    )
    .fg;
    assert_eq!(coarse, Some(depth(Rgb(52, 52, 52), false)));
    assert!(matches!(coarse, Some(Color::Indexed(_))));
}

#[test]
fn a_working_colour_in_colors_is_the_one_that_fades_and_the_terminal_theme_doesnt_fade() {
    let orange = Rgb(0xff, 0x80, 0x00);
    use_theme(Theme::Dark, Overrides::from([(Role::Working, orange)]));
    let truecolor = with_palette(|palette| palette.truecolor);
    assert_eq!(
        working_fade(0),
        Some(fade(Preset::Dark, orange, truecolor, 0))
    );
    assert_eq!(
        working_fade(0).and_then(|style| style.fg),
        Some(depth(orange, truecolor))
    );
    switch(Theme::Terminal);
    assert_eq!(working_fade(0), None);
}

/// The fill your message is painted in under `theme`, the terminal having
/// answered `background`, in 24-bit colour.
fn painted(theme: Theme, background: Option<Rgb>) -> Option<Style> {
    painted_at(theme, background, true)
}

/// As [`painted`], at the depth `truecolor` says.
fn painted_at(theme: Theme, background: Option<Rgb>, truecolor: bool) -> Option<Style> {
    *PALETTE.write().unwrap() = Some(Palette {
        theme,
        background,
        overrides: Overrides::new(),
        truecolor,
    });
    message_fill()
}

#[test]
fn a_message_is_painted_a_shade_of_the_background_with_the_themes_text_on_it() {
    let fill = |bg: (u8, u8, u8), fg: (u8, u8, u8)| {
        Some(
            Style::new()
                .bg(Color::Rgb(bg.0, bg.1, bg.2))
                .fg(Color::Rgb(fg.0, fg.1, fg.2)),
        )
    };
    // As Codex paints it: 16% toward white on dark, 2% toward black on light.
    assert_eq!(
        painted(Theme::Auto, Some(Rgb(0x10, 0x10, 0x10))),
        fill((0x36, 0x36, 0x36), (0xd4, 0xd4, 0xd4))
    );
    assert_eq!(
        painted(Theme::Auto, Some(Rgb(0xfa, 0xfa, 0xf5))),
        fill((0xf5, 0xf5, 0xf0), (0x1e, 0x1e, 0x1e))
    );
    // A theme chosen shades the background the terminal gave, or its own
    // where the terminal didn't say.
    assert_eq!(
        painted(Theme::Dark, Some(Rgb(0x10, 0x10, 0x10))),
        fill((0x36, 0x36, 0x36), (0xd4, 0xd4, 0xd4))
    );
    assert_eq!(
        painted(Theme::Dark, None),
        fill((0x42, 0x42, 0x42), (0xd4, 0xd4, 0xd4))
    );
    assert_eq!(
        painted(Theme::Light, None),
        fill((0xfa, 0xfa, 0xfa), (0x1e, 0x1e, 0x1e))
    );
}

#[test]
fn the_terminals_own_colours_paint_no_message() {
    assert_eq!(painted(Theme::Terminal, Some(Rgb(0x10, 0x10, 0x10))), None);
    assert_eq!(painted(Theme::Auto, None), None);
}

#[test]
fn without_colour_no_message_is_painted() {
    mark::use_no_color();
    assert_eq!(painted(Theme::Dark, Some(Rgb(0x10, 0x10, 0x10))), None);
}

#[test]
fn without_24_bit_colour_a_message_takes_the_nearest_of_the_256() {
    assert_eq!(
        painted_at(Theme::Auto, Some(Rgb(0x10, 0x10, 0x10)), false),
        Some(Style::new().bg(Color::Indexed(237)).fg(Color::Indexed(188)))
    );
    // On white, 2% toward black rounds back to white: the band is gone.
    assert_eq!(
        painted_at(Theme::Light, None, false).and_then(|fill| fill.bg),
        Some(Color::Indexed(231))
    );
}

#[test]
fn every_theme_but_the_terminals_own_asks_the_terminal_for_its_background() {
    for (theme, asks) in [
        (Theme::Auto, true),
        (Theme::Dark, true),
        (Theme::Light, true),
        (Theme::Terminal, false),
    ] {
        use_theme(theme, Overrides::new());
        assert_eq!(asks_background(), asks, "{theme:?}");
    }
}
