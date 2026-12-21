use super::*;
use crate::command::COMMANDS;

fn yours() -> Menu {
    Menu::new(vec![
        (
            "release-notes".to_owned(),
            "draft release notes from the merged pull requests".to_owned(),
        ),
        ("review".to_owned(), "review it my way".to_owned()),
    ])
}

fn shown(menu: &Menu, typed: &str) -> Vec<String> {
    menu.rows(typed, 80).0.iter().map(Row::text).collect()
}

#[test]
fn the_names_that_start_with_what_you_typed_show_in_their_groups() {
    let menu = Menu::new(vec![(
        "release-notes".to_owned(),
        "draft release notes from the merged pull requests".to_owned(),
    )]);
    assert_eq!(
        shown(&menu, "/re"),
        [
            "Session",
            "❯ /remote [line]    use this session from your phone",
            "  /resume [number]  pick one of this folder's other sessions to resume",
            "Skills",
            "  /review [text]    have the reviewer agent review the current changes",
            "  /release-notes    draft release notes from the merged pull requests",
            "↑↓ move · Tab complete · Enter run · Esc close",
        ]
    );
    assert!(menu.is_open("/"));
    for closed in ["/re ", "/resume 2", "/re\nx", "re", "/nothing"] {
        assert!(!menu.is_open(closed), "{closed:?}");
    }
}

#[test]
fn your_skill_takes_the_place_of_the_built_in_one_it_replaces() {
    assert_eq!(
        shown(&yours(), "/rev"),
        [
            "Skills",
            "❯ /review  review it my way",
            "↑↓ move · Tab complete · Enter run · Esc close",
        ]
    );
}

#[test]
fn ten_entries_show_at_a_time_around_the_selected_one() {
    let mut menu = yours();
    let first = shown(&menu, "/");
    assert_eq!(
        first.len(),
        10 + 1 + 1,
        "ten entries, under their one heading, and the keys"
    );
    assert_eq!(
        first[1],
        "❯ /plan <task>       explore in read mode and propose a plan to accept"
    );
    for _ in 0..30 {
        menu.key(KeyCode::Down, "/");
    }
    let last = shown(&menu, "/");
    assert_eq!(
        last[last.len() - 2],
        "❯ /review               review it my way"
    );
    assert_eq!(last[0], "Settings");
}

#[test]
fn tab_completes_enter_sends_or_waits_for_what_it_needs_and_esc_closes() {
    let mut menu = yours();
    assert_eq!(menu.key(KeyCode::Down, "/co"), Chose::Nothing);
    assert_eq!(
        menu.key(KeyCode::Tab, "/co"),
        Chose::Fill("/cost ".to_owned())
    );
    assert_eq!(
        menu.key(KeyCode::Enter, "/co"),
        Chose::Send("/cost".to_owned())
    );
    menu.edited("/co");
    assert_eq!(
        menu.key(KeyCode::Enter, "/co"),
        Chose::Send("/compact".to_owned())
    );
    assert_eq!(
        menu.key(KeyCode::Enter, "/pl"),
        Chose::Fill("/plan ".to_owned())
    );
    assert_eq!(menu.key(KeyCode::Esc, "/pl"), Chose::Nothing);
    assert!(!menu.is_open("/pl"), "closed until the input changes");
    menu.edited("/pl");
    assert!(menu.is_open("/pl"));
}

#[test]
fn the_menus_commands_are_the_interfaces_own() {
    let mut commands: Vec<&str> = ENTRIES
        .iter()
        .filter(|entry| entry.group != Group::Skills)
        .map(|entry| entry.name)
        .collect();
    // `/quit` is `/exit`'s other name, with no entry of its own, and no
    // skill may take it.
    commands.push("quit");
    commands.sort_unstable();
    assert_eq!(commands, COMMANDS);
}

#[test]
fn help_lists_the_menus_entries_then_the_keys() {
    let help = crate::command::help();
    assert_eq!(help[0], "commands:");
    assert_eq!(
        help[1],
        "  /plan <task>         explore in read mode and propose a plan to accept"
    );
    assert_eq!(
        help[9],
        "                       (a command's or an agent's changes stay, except to a file the turn's edits changed)"
    );
    assert!(help.contains(
        &"  /clear               start a new conversation; this one stays for /resume".to_owned()
    ));
    assert_eq!(help.len(), 1 + ENTRIES.len() + 1 + 17);
    assert_eq!(
        help.last().unwrap(),
        "  ?                    this list, when the input is empty"
    );
}

#[test]
fn a_name_typed_whole_is_selected_though_others_start_with_it() {
    let mut menu = Menu::new(vec![("co".to_owned(), "check out".to_owned())]);
    menu.edited("/co");
    assert_eq!(
        menu.key(KeyCode::Enter, "/co"),
        Chose::Send("/co".to_owned())
    );
    menu.edited("/model");
    assert_eq!(
        menu.key(KeyCode::Enter, "/model"),
        Chose::Send("/model".to_owned())
    );
}

#[test]
fn compact_shows_it_takes_a_focus() {
    assert_eq!(
        shown(&yours(), "/comp"),
        [
            "Session",
            "❯ /compact [focus]  summarize the earlier turns, keeping what you name",
            "↑↓ move · Tab complete · Enter run · Esc close",
        ]
    );
}

#[test]
fn doctors_line_fits_sixty_columns_in_the_menu_and_in_help() {
    let menu = Menu::new(Vec::new());
    let rows: Vec<String> = menu.rows("/doc", 60).0.iter().map(Row::text).collect();
    assert_eq!(rows[1], "❯ /doctor  check the endpoints, keys and sandbox");
    let help = crate::command::help();
    let line = help
        .iter()
        .find(|line| line.trim_start().starts_with("/doctor"))
        .unwrap();
    assert_eq!(
        line,
        "  /doctor              check the endpoints, keys and sandbox"
    );
    assert!(line.chars().count() <= 60, "{line}");
}

#[test]
fn the_create_lines_fit_sixty_columns_in_the_menu_and_in_help() {
    let menu = Menu::new(Vec::new());
    let rows: Vec<String> = menu.rows("/create", 60).0.iter().map(Row::text).collect();
    assert_eq!(
        rows[1..3],
        [
            "❯ /create-skill [text]  write a new skill for this project",
            "  /create-agent [text]  write a new agent for this project",
        ]
    );
    let help = crate::command::help();
    for name in ["/create-skill", "/create-agent"] {
        let line = help
            .iter()
            .find(|line| line.trim_start().starts_with(name))
            .unwrap();
        assert!(line.chars().count() <= 60, "{line}");
    }
}
