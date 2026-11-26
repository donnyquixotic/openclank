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
