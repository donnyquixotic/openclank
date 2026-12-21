use openclank_core::frontend::{EventKind, Permissions};
use openclank_core::permissions::Autonomy;
use openclank_core::record::{ApprovalRequested, PermissionMode, ToolCall};

use super::*;
use crate::app::{Open, Picking};
use crate::testing::event;

/// A command's approval, open.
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
