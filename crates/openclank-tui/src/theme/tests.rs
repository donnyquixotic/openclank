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

#[test]
fn the_light_themes_green_is_the_same_for_whats_finished_and_added_at_either_depth() {
    for role in [Role::Finished, Role::Added] {
        let green = preset_colour(Preset::Light, role);
        assert_eq!(depth(green, true), Color::Rgb(0x15, 0x75, 0x32));
        // The cube's (0, 135, 95).
        assert_eq!(depth(green, false), Color::Indexed(29));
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
