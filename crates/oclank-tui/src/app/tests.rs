use std::sync::Arc;

use insta::assert_snapshot;
use oclank_core::frontend::{Command, Submission};
use oclank_core::record::{InputSource, InputState, RecordBody, TurnEnd, UserInput};
use oclank_core::redact::Redactor;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Position;

use super::App;
use crate::testing::{delta, record, turn_finished, turn_started};

fn app() -> App {
    App::new(Arc::new(Redactor::new()))
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn queued(text: &str) -> RecordBody {
    RecordBody::UserInput(UserInput {
        text: text.to_owned(),
        attachments: Vec::new(),
        images: Vec::new(),
        source: InputSource::Tui,
        state: InputState::Queued,
    })
}

/// The viewport drawn at `width` by `height`, and where its cursor is.
fn drawn(app: &App, width: u16, height: u16) -> (TestBackend, Position) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| app.draw(frame)).unwrap();
    let cursor = terminal.get_cursor_position().unwrap();
    (terminal.backend().clone(), cursor)
}

#[test]
fn an_idle_viewport_is_the_rule_the_prompt_and_the_status() {
    let app = app();
    assert_eq!(app.height(20), 3);
    let (backend, cursor) = drawn(&app, 20, 3);
    assert_snapshot!(backend);
    assert_eq!(cursor, Position::new(2, 1));
}

#[test]
fn a_running_turn_shows_its_reply_and_queued_input_above_the_prompt() {
    let mut app = app();
    app.apply(&turn_started());
    app.apply(&delta(1, "Working on **it**"));
    app.apply(&record(queued("and then this")));
    for c in "typing".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    assert_eq!(app.height(30), 6);
    let (backend, cursor) = drawn(&app, 30, 6);
    assert_snapshot!(backend);
    assert_eq!(cursor, Position::new(8, 4));
}

#[test]
fn a_short_viewport_keeps_the_newest_live_rows() {
    let mut app = app();
    app.apply(&delta(1, "one\ntwo\nthree\nfour"));
    let (backend, _) = drawn(&app, 12, 4);
    assert_snapshot!(backend);
}

#[test]
fn a_tall_input_keeps_the_cursor_in_view() {
    let mut app = app();
    app.paste("1\n2\n3\n4\n5");
    let (backend, cursor) = drawn(&app, 12, 4);
    assert_snapshot!(backend);
    assert_eq!(cursor, Position::new(3, 2));
}

#[test]
fn finished_lines_are_wrapped_to_the_width() {
    let mut app = app();
    app.apply(&delta(1, "one two three\n\nnext"));
    let lines: Vec<String> = app
        .take_finished(8)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(lines, ["one two", "three"]);
    assert_eq!(app.take_finished(8).len(), 0);
}

#[test]
fn enter_submits_the_input_from_the_interface() {
    let mut app = app();
    app.paste("hello");
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Submit(Submission {
            text: "hello".to_owned(),
            attachments: Vec::new(),
            images: Vec::new(),
            source: InputSource::Tui,
        }))
    );
}

#[test]
fn ctrl_c_stops_a_turn_then_clears_the_input_then_quits() {
    let mut app = app();
    app.apply(&turn_started());
    app.paste("draft");
    assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
    app.apply(&turn_finished(TurnEnd::Cancelled));
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(app.key(ctrl('d')), None);
    assert_eq!(app.key(ctrl('c')), None);
    assert_eq!(app.key(ctrl('c')), Some(Command::Quit));
    assert_eq!(app.key(ctrl('d')), Some(Command::Quit));
}

#[test]
fn the_drawn_input_never_shows_a_known_value() {
    let value = "abcdefgh-1234";
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value(value), Ok(()));
    let mut app = App::new(Arc::new(redactor));
    let drawn_text = |app: &App| {
        let (backend, _) = drawn(app, 30, 3);
        backend
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>()
    };
    app.paste(value);
    assert!(!drawn_text(&app).contains(value));
    let sent = app.key(key(KeyCode::Enter));
    assert!(matches!(sent, Some(Command::Submit(Submission { ref text, .. })) if text == value));
    app.key(key(KeyCode::Up));
    assert!(!drawn_text(&app).contains(value));
}

#[test]
fn the_drawn_input_never_joins_a_known_value() {
    let value = "abcdefgh-1234";
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value(value), Ok(()));
    let mut app = App::new(Arc::new(redactor));
    let pasted = "abcdefgh\u{200B}-1234";
    app.paste(pasted);
    let (backend, _) = drawn(&app, 30, 3);
    let text: String = backend
        .buffer()
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(!text.contains(value), "{text:?}");
    let sent = app.key(key(KeyCode::Enter));
    assert!(matches!(sent, Some(Command::Submit(Submission { ref text, .. })) if text == pasted));
}

#[test]
fn the_cursor_stays_inside_the_viewport_at_any_size() {
    let mut app = app();
    app.paste("\u{754C}one\ntwo three four");
    for width in 1..8 {
        for height in 1..6 {
            let (_, cursor) = drawn(&app, width, height);
            assert!(
                cursor.x < width && cursor.y < height,
                "{width}x{height}: {cursor:?}"
            );
        }
    }
}
