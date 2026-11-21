//! The fullscreen view: the conversation on the alternate screen, scrolled
//! by its keys and the wheel, redrawn at a new size, switched to and from
//! scrollback, and left with the main screen as it was.

use ratatui::crossterm::event::{Event as TerminalEvent, MouseButton, MouseEvent, MouseEventKind};

use super::*;
use crate::settings::Screen as Setting;
use crate::terminal::fullscreen::{SCROLLED, SELECT};
use crate::terminal::{CONTINUE, input, undo};

/// Paragraphs `1..=count` as one finished reply, then a reply still
/// streaming.
fn paragraphs(count: usize) -> String {
    let text: Vec<String> = (1..=count).map(|n| format!("paragraph {n}")).collect();
    format!("{}\n\nstill stre", text.join("\n\n"))
}

/// A fullscreen session of `width` by `height` on a terminal whose first
/// row shows what the shell printed, after `text` arrived.
fn fullscreen(width: u16, height: u16, text: &str) -> (Screen<TestBackend>, App) {
    let mut backend = TestBackend::with_lines(["$ ls -la"]);
    backend.resize(width, height);
    backend.set_cursor_position(Position::new(0, 1)).unwrap();
    let mut screen = open(backend, 3);
    let mut app = App::new(Arc::default()).with_screen(Setting::Fullscreen);
    app.apply(&delta(1, text));
    screen.draw(&mut app, *START).unwrap();
    (screen, app)
}

fn shown(screen: &Screen<TestBackend>) -> Vec<String> {
    rows(screen.terminal.backend().inner().buffer())
}

fn press(app: &mut App, screen: &mut Screen<TestBackend>, code: KeyCode, modifiers: KeyModifiers) {
    let key = TerminalEvent::Key(KeyEvent::new(code, modifiers));
    input(app, screen, key);
    screen.draw(app, *START).unwrap();
}

fn wheel(app: &mut App, screen: &mut Screen<TestBackend>, kind: MouseEventKind) {
    let mouse = MouseEvent {
        kind,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    input(app, screen, TerminalEvent::Mouse(mouse));
    screen.draw(app, *START).unwrap();
}

#[test]
fn the_conversation_fills_the_alternate_screen_above_the_input() {
    let (screen, _) = fullscreen(40, 8, &paragraphs(1));
    assert_eq!(
        shown(&screen)[..4],
        ["paragraph 1", "", "still stre", ""],
        "{:#?}",
        shown(&screen)
    );
    assert!(shown(&screen)[5].starts_with('─'));
    assert!(!shown(&screen).contains(&"$ ls -la".to_owned()));
}

#[test]
fn the_rows_shown_are_the_rows_scrollback_writes() {
    let text = WRAPPING.concat();
    let (mut inline, mut app) = session(30, 40, &[&text]);
    inline.draw(&mut app, *START).unwrap();
    let written = everything(&inline, &[]);
    let (screen, _) = fullscreen(30, 40, &text);
    let full = shown(&screen);
    let finished = written.iter().position(|row| row.starts_with('─')).unwrap();
    assert_eq!(full[..finished], written[..finished]);
}

#[test]
fn the_keys_and_the_wheel_scroll_and_stop_at_both_ends() {
    let (mut screen, mut app) = fullscreen(50, 10, &paragraphs(20));
    let first = |screen: &Screen<TestBackend>| shown(screen)[0].clone();
    let latest = first(&screen);
    press(&mut app, &mut screen, KeyCode::PageUp, KeyModifiers::NONE);
    let up = first(&screen);
    assert_ne!(up, latest);
    wheel(&mut app, &mut screen, MouseEventKind::ScrollUp);
    assert_ne!(first(&screen), up);
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    assert_eq!(first(&screen), "paragraph 1");
    wheel(&mut app, &mut screen, MouseEventKind::ScrollUp);
    assert_eq!(first(&screen), "paragraph 1", "the view stops at the start");
    assert!(shown(&screen).contains(&SCROLLED.to_owned()));
    for _ in 0..20 {
        press(&mut app, &mut screen, KeyCode::PageDown, KeyModifiers::NONE);
    }
    assert_eq!(first(&screen), latest, "the view stops at the end");
    assert!(!shown(&screen).contains(&SCROLLED.to_owned()));
}

#[test]
fn output_while_scrolled_up_leaves_the_view_until_it_follows_again() {
    let (mut screen, mut app) = fullscreen(50, 10, &paragraphs(20));
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    app.apply(&delta(1, "aming\n\nmore"));
    screen.draw(&mut app, *START).unwrap();
    assert_eq!(shown(&screen)[0], "paragraph 1");
    assert!(shown(&screen).contains(&SCROLLED.to_owned()));
    press(&mut app, &mut screen, KeyCode::End, KeyModifiers::CONTROL);
    assert!(shown(&screen).contains(&"more".to_owned()));
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    app.paste("next question");
    screen.draw(&mut app, *START).unwrap();
    assert!(shown(&screen).contains(&SCROLLED.to_owned()));
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!shown(&screen).contains(&SCROLLED.to_owned()));
}

#[test]
fn a_plain_drag_says_how_to_select_once() {
    let (mut screen, mut app) = fullscreen(80, 10, &paragraphs(1));
    wheel(
        &mut app,
        &mut screen,
        MouseEventKind::Drag(MouseButton::Left),
    );
    assert!(shown(&screen).contains(&SELECT.to_owned()));
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('x'),
        KeyModifiers::NONE,
    );
    wheel(
        &mut app,
        &mut screen,
        MouseEventKind::Drag(MouseButton::Left),
    );
    assert!(!shown(&screen).contains(&SELECT.to_owned()));
}

#[test]
fn a_resize_keeps_the_top_passage_or_the_latest_and_purges_nothing() {
    let (mut screen, mut app) = fullscreen(40, 10, &paragraphs(20));
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    for _ in 0..2 {
        press(&mut app, &mut screen, KeyCode::PageDown, KeyModifiers::NONE);
    }
    let top = shown(&screen)[0].clone();
    for width in [20, 60] {
        screen.terminal.backend_mut().inner_mut().resize(width, 10);
        screen.draw(&mut app, *START).unwrap();
        assert_eq!(shown(&screen)[0], top, "{width}");
    }
    press(&mut app, &mut screen, KeyCode::End, KeyModifiers::CONTROL);
    screen.terminal.backend_mut().inner_mut().resize(30, 12);
    screen.draw(&mut app, *START).unwrap();
    assert!(shown(&screen).contains(&"still stre".to_owned()));
    assert_eq!(
        screen.terminal.backend().inner().scrollback().area.height,
        0
    );
}

#[test]
fn a_conversation_past_the_rewrite_cap_scrolls_to_its_first_row() {
    let (mut screen, mut app) = fullscreen(40, 10, &paragraphs(6_000));
    screen.terminal.backend_mut().inner_mut().resize(30, 10);
    screen.draw(&mut app, *START).unwrap();
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    assert_eq!(shown(&screen)[0], "paragraph 1");
}

#[test]
fn an_approval_is_whole_and_answers_while_scrolled_up_and_across_a_resize() {
    let (mut screen, mut app) = fullscreen(60, 14, &paragraphs(20));
    press(&mut app, &mut screen, KeyCode::PageUp, KeyModifiers::NONE);
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "c".to_owned(),
        tool: "command".to_owned(),
        args_display: String::new(),
    })));
    app.apply(&record(RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(5),
        display: "$ cargo test".to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
    })));
    screen.terminal.backend_mut().inner_mut().resize(50, 14);
    screen.draw(&mut app, *START).unwrap();
    let text = shown(&screen).join("\n");
    for line in ["Make this change?", "› Yes (y)", "No (n)", SCROLLED] {
        assert!(text.contains(line), "{text}");
    }
    let yes = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    assert!(matches!(
        app.key(yes),
        Some(Command::Answer {
            session: None,
            op: Seq(5),
            ..
        })
    ));
}

#[test]
fn switching_screens_writes_the_conversation_to_scrollback_once_and_back() {
    let (mut screen, mut app) = fullscreen(40, 8, &paragraphs(3));
    app = app.with_screen(Setting::Scrollback);
    screen.draw(&mut app, *START).unwrap();
    assert!(screen.conversation.is_none());
    let written = everything(&screen, &[]);
    assert_eq!(
        written.iter().filter(|row| *row == "paragraph 2").count(),
        1,
        "{written:#?}"
    );
    app = app.with_screen(Setting::Fullscreen);
    screen.draw(&mut app, *START).unwrap();
    assert_eq!(
        shown(&screen)[..5],
        ["paragraph 2", "", "paragraph 3", "", "still stre"]
    );
}

#[test]
fn leaving_the_fullscreen_view_brings_back_the_main_screen_and_says_how_to_continue() {
    let (mut screen, _) = fullscreen(60, 8, &paragraphs(3));
    screen.leave().unwrap();
    assert_eq!(shown(&screen)[..2], ["$ ls -la", CONTINUE]);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "on a console without ANSI, crossterm switches screens and the mouse through the console API"
)]
fn the_terminal_is_sent_the_fullscreen_sequences() {
    let mut sent = Vec::new();
    let mut backend = CrosstermBackend::new(&mut sent);
    backend.enter_fullscreen().unwrap();
    backend.leave_fullscreen(Some("bye")).unwrap();
    backend.flush().unwrap();
    let sent = String::from_utf8(sent).unwrap();
    assert!(sent.starts_with("\x1b[?1049h\x1b[?1000h"), "{sent:?}");
    assert!(sent.contains("\x1b[?1000l"), "{sent:?}");
    assert!(sent.ends_with("\x1b[?1049lbye\r\n"), "{sent:?}");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "on a console without ANSI, crossterm switches screens and the mouse through the console API"
)]
fn a_panic_leaves_the_fullscreen_view_as_quitting_does() {
    let mut quitting = Vec::new();
    let mut backend = CrosstermBackend::new(&mut quitting);
    backend.leave_fullscreen(Some(CONTINUE)).unwrap();
    backend.flush().unwrap();
    CrosstermBackend::new(Vec::new())
        .enter_fullscreen()
        .unwrap();
    let mut restored = Vec::new();
    undo(&mut restored).unwrap();
    assert!(restored.starts_with(&quitting), "{restored:?}");
    let mut again = Vec::new();
    undo(&mut again).unwrap();
    assert_eq!(
        &restored[quitting.len()..],
        &again[..],
        "the view is left once"
    );
}
