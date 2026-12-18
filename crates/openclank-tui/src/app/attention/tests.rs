use openclank_core::record::{ApprovalRequested, RecordBody, TurnEnd};

use super::*;
use crate::testing::{OP, record, turn_finished, turn_started};

fn app_in(folder: &str) -> App {
    let mut app = App::default();
    app.name_folder(folder);
    app
}

fn asking() -> openclank_core::frontend::Event {
    record(RecordBody::ApprovalRequested(ApprovalRequested {
        op: OP,
        display: "$ make".to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    }))
}

#[test]
fn the_title_is_the_state_and_the_folders_name() {
    let mut app = app_in("~/src/openclank-demo");
    assert_eq!(app.title(), "○ openclank-demo");
    app.apply(&turn_started());
    assert_eq!(app.title(), "• openclank-demo");
    app.apply(&asking());
    assert_eq!(app.title(), "● needs you · openclank-demo");
    app.apply(&turn_finished(TurnEnd::Completed));
    assert_eq!(app.title(), "○ openclank-demo");
    assert_eq!(app_in("~").title(), "○ ~");
    assert_eq!(app_in("~/a\u{1b}]0;b\u{7}c").title(), "○ a]0;bc");
}

#[test]
fn the_bell_rings_once_for_a_turns_end_or_a_question_only_after_focus_is_lost() {
    let mut app = app_in("~/demo");
    app.apply(&turn_started());
    app.apply(&turn_finished(TurnEnd::Completed));
    assert!(!app.take_bell(), "focused: no bell");
    app.focus(false);
    app.apply(&turn_started());
    assert!(!app.take_bell(), "a turn's start rings nothing");
    app.apply(&asking());
    assert!(app.take_bell(), "something needs you");
    assert!(!app.take_bell(), "once");
    app.apply(&turn_finished(TurnEnd::Cancelled));
    assert!(app.take_bell(), "the turn ended");
    app.focus(true);
    app.apply(&turn_started());
    app.apply(&turn_finished(TurnEnd::Completed));
    assert!(!app.take_bell(), "focus came back");
}
