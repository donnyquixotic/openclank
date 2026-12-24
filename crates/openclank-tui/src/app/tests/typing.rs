use std::time::{Duration, Instant};

use openclank_core::frontend::{EventKind, Permissions};
use openclank_core::permissions::Autonomy;
use openclank_core::record::{ApprovalRequested, PermissionMode, ToolCall};

use super::*;
use crate::app::{Open, Picking};
use crate::testing::event;

/// A command's approval, open, whatever was typed before it.
fn asked(app: &mut App) {
    app.apply(&turn_started());
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "c".to_owned(),
        tool: "shell".to_owned(),
        args_display: String::new(),
    })));
    app.apply(&record(RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(5),
        display: "$ cargo test".to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    })));
    app.open_held(Instant::now() + Duration::from_secs(1));
    assert!(app.prompt.is_some(), "open");
}

fn typed(app: &mut App, text: &str) {
    for c in text.chars() {
        assert_eq!(app.key(key(KeyCode::Char(c))), None, "{c}");
    }
}

fn message(text: &str) -> Command {
    Command::Submit(Submission {
        text: text.to_owned(),
        source: InputSource::Tui,
    })
}

/// Whether drawing shows the cursor; the test backend says so only in its
/// debug output.
fn cursor_shown(app: &App) -> bool {
    let (backend, _) = drawn(app, 80, 12);
    format!("{backend:?}").contains("cursor: true")
}

#[test]
fn typing_closes_the_mcp_list_and_enter_sends_what_was_typed() {
    let mut app = app();
    assert_eq!(submit(&mut app, "/mcp"), None);
    assert!(matches!(app.picker, Some(Open::Picker(_, Picking::Mcp))));
    assert_eq!(app.key(ctrl('o')), None);
    assert!(app.picker.is_some(), "a held key isn't typing");
    typed(&mut app, "hi");
    assert!(app.picker.is_none(), "the list closed");
    assert_eq!(app.key(key(KeyCode::Enter)), Some(message("hi")));
}

#[test]
fn typing_on_the_rules_tab_closes_it_so_enter_turns_no_switch() {
    let mut app = app();
    app.apply(&event(EventKind::Permissions(Permissions {
        mode: PermissionMode::Ask,
        rules: Vec::new(),
        problems: Vec::new(),
        switches: vec![
            (Autonomy::Git, false),
            (Autonomy::PushOrigin, false),
            (Autonomy::FetchAny, false),
        ],
    })));
    assert!(matches!(
        app.picker,
        Some(Open::Picker(_, Picking::Autonomy(_)))
    ));
    assert_eq!(app.key(key(KeyCode::Down)), None);
    typed(&mut app, "x");
    assert!(app.picker.is_none(), "the tab closed");
    assert_eq!(app.key(key(KeyCode::Enter)), Some(message("x")));
}

#[test]
fn typing_under_an_approval_neither_answers_it_nor_reaches_the_input() {
    let mut app = app();
    asked(&mut app);
    typed(&mut app, "q");
    assert!(app.prompt.is_some(), "still asking");
    assert_eq!(app.input.text().0, "");
}

#[test]
fn typing_leaves_a_confirmation_open_and_its_keys_say_nothing_of_typing() {
    let mut app = app();
    app.apply(&event(EventKind::UndoAsks {
        turn: 2,
        text: "Undo turn 2?".to_owned(),
    }));
    typed(&mut app, "q");
    assert!(matches!(
        app.picker,
        Some(Open::Picker(_, Picking::Undo(2)))
    ));
    assert_eq!(app.input.text().0, "");
    let shown = screen(&app);
    assert!(shown.contains("Enter to pick, Esc to close"), "{shown}");
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Undo { confirmed: Some(2) })
    );
}

#[test]
fn a_command_typed_over_a_list_opens_its_own_in_its_place() {
    let mut app = app().with_models(vec!["local/qwen".parse().unwrap()]);
    assert_eq!(submit(&mut app, "/model"), None);
    assert!(matches!(app.picker, Some(Open::Picker(_, Picking::Model))));
    typed(&mut app, "/theme");
    assert!(app.picker.is_none(), "the list closed");
    assert!(app.menu_typed().is_some(), "the / menu is open");
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    assert!(matches!(app.picker, Some(Open::Picker(_, Picking::Theme))));
}

#[test]
fn a_paste_closes_a_list_that_yields_and_lands_in_the_input() {
    let mut app = app();
    assert_eq!(submit(&mut app, "/mcp"), None);
    app.paste("a pasted line");
    assert!(app.picker.is_none(), "the list closed");
    assert_eq!(app.input.text().0, "a pasted line");
}

#[test]
fn the_cursor_shows_only_where_typing_goes_into_the_input() {
    let mut app = app();
    assert!(cursor_shown(&app));
    assert_eq!(submit(&mut app, "/mcp"), None);
    assert!(cursor_shown(&app), "a list that yields");
    asked(&mut app);
    assert!(!cursor_shown(&app), "an approval over it");
    let mut app = super::app();
    app.apply(&crate::testing::todo(3, &[("write it", "pending")]));
    assert_eq!(app.key(ctrl('t')), None);
    assert!(!cursor_shown(&app), "/tasks");
}

/// The screen at 80 by 24, tall enough for a list of ten.
fn tall(app: &App) -> String {
    let (backend, _) = drawn(app, 80, 24);
    format!("{backend:?}")
}

/// `/model` open over twelve models, two of which hold "bet".
fn twelve_models() -> App {
    let names = [
        "local/alpha",
        "local/beta",
        "local/gamma",
        "local/delta",
        "remote/alphabet",
        "remote/epsilon",
        "remote/zeta",
        "remote/eta",
        "remote/theta",
        "remote/iota",
        "remote/kappa",
        "remote/lambda",
    ];
    let mut app = app().with_models(names.map(|name| name.parse().unwrap()).to_vec());
    assert_eq!(submit(&mut app, "/model"), None);
    app
}

fn switch(endpoint: &str, model: &str) -> Command {
    Command::SetModel(Binding {
        endpoint: endpoint.to_owned(),
        model: model.to_owned(),
        effort: None,
    })
}

#[test]
fn typing_narrows_the_model_list_and_enter_switches_to_the_match_selected() {
    let mut app = twelve_models();
    assert!(!cursor_shown(&app), "typing goes to the filter");
    let shown = tall(&app);
    assert!(shown.contains("type to filter, Esc to close"), "{shown}");
    typed(&mut app, "BET");
    let shown = tall(&app);
    assert!(
        shown.contains("Switch the model · 2 of 12 match"),
        "{shown}"
    );
    assert!(shown.contains("Filter: BET"), "{shown}");
    assert!(shown.contains("❯ local/beta"), "{shown}");
    assert!(shown.contains("  remote/alphabet"), "{shown}");
    assert!(!shown.contains("local/alpha "), "{shown}");
    assert!(shown.contains("type to filter, Esc to clear"), "{shown}");
    assert_eq!(app.key(key(KeyCode::Down)), None);
    assert_eq!(app.key(key(KeyCode::Down)), None, "the last match stays");
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(switch("remote", "alphabet"))
    );
    assert_eq!(app.input.text().0, "");
    assert!(app.picker.is_none(), "closed once picked");
}

#[test]
fn esc_clears_the_model_filter_then_closes_and_backspace_stops_at_empty() {
    let mut app = twelve_models();
    typed(&mut app, "zz");
    assert!(tall(&app).contains("No model matches"));
    assert_eq!(app.key(key(KeyCode::Enter)), None, "nothing to pick");
    assert!(app.picker.is_some());
    assert_eq!(app.key(key(KeyCode::Backspace)), None);
    assert!(tall(&app).contains("Filter: z "));
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(!tall(&app).contains("Filter: z"), "cleared");
    assert_eq!(app.key(key(KeyCode::Backspace)), None);
    assert!(
        app.picker.is_some(),
        "Backspace on an empty filter does nothing"
    );
    assert_eq!(app.key(key(KeyCode::Enter)), Some(switch("local", "alpha")));
    assert_eq!(submit(&mut app, "/model"), None);
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(app.picker.is_none(), "Esc with no filter closes");
    assert_eq!(app.input.text().0, "");
}

#[test]
fn a_slash_in_a_model_filter_is_part_of_it_and_a_paste_goes_into_it() {
    let mut app = twelve_models();
    typed(&mut app, "remote/");
    assert!(app.menu_typed().is_none(), "no / menu");
    assert!(tall(&app).contains("8 of 12 match"));
    app.paste("ka");
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(switch("remote", "kappa"))
    );
    assert_eq!(app.input.text().0, "");
}

#[test]
fn a_line_from_the_phone_leaves_the_model_list_and_its_filter_as_they_are() {
    let mut app = twelve_models();
    typed(&mut app, "bet");
    assert_eq!(app.submit("hi".to_owned()), Some(message("hi")));
    assert!(tall(&app).contains("Filter: bet"));
    assert_eq!(app.key(key(KeyCode::Enter)), Some(switch("local", "beta")));
}

#[test]
fn typing_narrows_the_fork_list_and_a_slash_before_it_opens_the_menu() {
    let said = |seq, text: &str| {
        let mut event = record(RecordBody::UserInput(UserInput {
            text: text.to_owned(),
            source: InputSource::Tui,
            state: InputState::Immediate,
        }));
        if let EventKind::Record(appended) = &mut event.kind {
            appended.record.seq = Seq(seq);
        }
        event
    };
    let mut app = app();
    app.apply(&said(2, "fix the parser"));
    app.apply(&said(5, "add a flag"));
    app.apply(&said(8, "fix the docs"));
    assert_eq!(submit(&mut app, "/fork"), None);
    typed(&mut app, "your");
    assert!(tall(&app).contains("3 of 4 match"), "lower case finds Your");
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    typed(&mut app, "fix");
    let shown = tall(&app);
    assert!(shown.contains("2 of 4 match"), "{shown}");
    assert!(shown.contains("❯ Your message: fix the docs"), "{shown}");
    assert_eq!(app.key(key(KeyCode::Down)), None);
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Fork { at: Some(Seq(2)) })
    );
    assert_eq!(submit(&mut app, "/fork"), None);
    typed(&mut app, "x");
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(app.picker.is_some(), "Esc cleared the filter");
    typed(&mut app, "/");
    assert!(app.picker.is_none(), "the list closed");
    assert!(app.menu_typed().is_some(), "the / menu is open");
}

#[test]
fn typing_still_closes_theme_and_lands_in_the_input() {
    let mut app = app();
    assert_eq!(submit(&mut app, "/theme"), None);
    let shown = tall(&app);
    assert!(shown.contains("Esc or type to close"), "{shown}");
    assert!(!shown.contains("Filter:"), "{shown}");
    typed(&mut app, "d");
    assert!(app.picker.is_none(), "the list closed");
    assert_eq!(app.input.text().0, "d");
}

#[test]
fn a_pasted_line_end_is_left_out_of_the_model_filter() {
    let mut app = twelve_models();
    app.paste("remote/kappa\n");
    assert!(tall(&app).contains("1 of 12 match"));
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(switch("remote", "kappa"))
    );
}

/// What is typed in the filter of the list open, if it filters.
fn filter(app: &App) -> Option<&str> {
    match &app.picker {
        Some(Open::Picker(picker, _)) => picker.filter(),
        _ => None,
    }
}

#[test]
fn a_paste_under_an_approval_goes_where_it_did_and_not_into_the_filter() {
    let mut app = twelve_models();
    asked(&mut app);
    app.paste("cargo");
    assert_eq!(app.input.text().0, "cargo", "where a paste went before");
    assert_eq!(filter(&app), Some(""));
}
