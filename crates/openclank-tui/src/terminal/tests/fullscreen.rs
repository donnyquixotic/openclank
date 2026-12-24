//! The fullscreen view: the conversation on the alternate screen, scrolled
//! by its keys and the wheel, jumped to the bottom, selected and copied,
//! redrawn at a new size, switched to and from scrollback, and entered and
//! left with the main screen as it was.

use ratatui::style::Modifier;

use openclank_core::record::{ModeSet, PermissionMode};

use super::*;

use crate::settings::Screen as Setting;
use crate::terminal::fullscreen::JUMP;
use crate::terminal::{CONTINUE, undo};

/// Paragraphs `1..=count` as one finished reply, then a reply still
/// streaming.
fn paragraphs(count: usize) -> String {
    let text: Vec<String> = (1..=count).map(|n| format!("paragraph {n}")).collect();
    format!("{}\n\nstill stre", text.join("\n\n"))
}

/// A session started in the default fullscreen view, `width` by `height`,
/// on a terminal whose first row shows what the shell printed, after
/// `text` arrived.
fn fullscreen(width: u16, height: u16, text: &str) -> (Screen<TestBackend>, App) {
    let mut backend = TestBackend::with_lines(["$ ls -la"]);
    backend.resize(width, height);
    backend.set_cursor_position(Position::new(0, 1)).unwrap();
    let mut app = App::new(Arc::default());
    let size = backend.size().unwrap();
    let mut screen = Screen::start(&app, backend, size, 3, TestBackend::clone).unwrap();
    app.apply(&delta(1, text));
    screen.draw(&mut app, *START).unwrap();
    (screen, app)
}

fn shown(screen: &Screen<TestBackend>) -> Vec<String> {
    rows(screen.terminal.backend().inner().buffer())
}

/// The jump row's text, when the view shows it.
fn jump(screen: &Screen<TestBackend>) -> Option<String> {
    shown(screen).into_iter().find(|row| row.contains(JUMP))
}

fn press(app: &mut App, screen: &mut Screen<TestBackend>, code: KeyCode, modifiers: KeyModifiers) {
    let key = TerminalEvent::Key(KeyEvent::new(code, modifiers));
    input(app, screen, key, false);
    screen.draw(app, *START).unwrap();
}

fn wheel(app: &mut App, screen: &mut Screen<TestBackend>, kind: MouseEventKind) {
    mouse(app, screen, kind, (0, 0));
}

fn mouse(
    app: &mut App,
    screen: &mut Screen<TestBackend>,
    kind: MouseEventKind,
    (column, row): (u16, u16),
) -> Option<Command> {
    let mouse = MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let command = input(app, screen, TerminalEvent::Mouse(mouse), false);
    screen.draw(app, *START).unwrap();
    command
}

/// Drags from `from` to `to` with the left button.
fn drag(app: &mut App, screen: &mut Screen<TestBackend>, from: (u16, u16), to: (u16, u16)) {
    mouse(app, screen, MouseEventKind::Down(MouseButton::Left), from);
    mouse(app, screen, MouseEventKind::Drag(MouseButton::Left), to);
    mouse(app, screen, MouseEventKind::Up(MouseButton::Left), to);
}

fn clipboard() -> String {
    CLIPBOARD
        .with(|clipboard| clipboard.borrow().clone())
        .unwrap_or_default()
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
    assert_eq!(jump(&screen).as_deref(), Some("↓ Jump to bottom"));
    for _ in 0..20 {
        press(&mut app, &mut screen, KeyCode::PageDown, KeyModifiers::NONE);
    }
    assert_eq!(first(&screen), latest, "the view stops at the end");
    assert_eq!(jump(&screen), None);
}

#[test]
fn output_while_scrolled_up_leaves_the_view_until_it_follows_again() {
    let (mut screen, mut app) = fullscreen(50, 10, &paragraphs(20));
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    app.apply(&delta(1, "aming\n\nmore\n\nand more\n\nlast"));
    screen.draw(&mut app, *START).unwrap();
    assert_eq!(shown(&screen)[0], "paragraph 1");
    assert_eq!(
        jump(&screen).as_deref(),
        Some("↓ Jump to bottom · 3 new messages")
    );
    press(&mut app, &mut screen, KeyCode::End, KeyModifiers::CONTROL);
    assert!(shown(&screen).contains(&"and more".to_owned()));
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    assert_eq!(jump(&screen).as_deref(), Some("↓ Jump to bottom"));
    app.paste("next question");
    screen.draw(&mut app, *START).unwrap();
    assert!(jump(&screen).is_some());
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(jump(&screen), None);
}

#[test]
fn a_click_on_the_jump_row_end_and_esc_each_jump_to_the_bottom() {
    let (mut screen, mut app) = fullscreen(50, 10, &paragraphs(20));
    let foot = u16::try_from(
        shown(&screen)
            .iter()
            .position(|row| row.starts_with('─'))
            .unwrap()
            - 2,
    )
    .unwrap();
    for jumps in [
        |app: &mut App, screen: &mut Screen<TestBackend>, foot: u16| {
            mouse(
                app,
                screen,
                MouseEventKind::Down(MouseButton::Left),
                (3, foot),
            );
        },
        |app: &mut App, screen: &mut Screen<TestBackend>, _| {
            press(app, screen, KeyCode::End, KeyModifiers::NONE);
        },
        |app: &mut App, screen: &mut Screen<TestBackend>, _| {
            press(app, screen, KeyCode::Esc, KeyModifiers::NONE);
        },
    ] {
        press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
        assert!(jump(&screen).is_some());
        jumps(&mut app, &mut screen, foot);
        assert_eq!(jump(&screen), None);
        assert!(shown(&screen).contains(&"still stre".to_owned()));
    }
}

#[test]
fn esc_closes_what_is_open_then_jumps_and_only_at_the_bottom_stops_the_turn() {
    let (mut screen, mut app) = fullscreen(50, 10, &paragraphs(20));
    app.apply(&turn_started());
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    app.paste("/");
    assert!(app.overlay_open(), "the / menu is open");
    let esc = TerminalEvent::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(input(&mut app, &mut screen, esc.clone(), false), None);
    screen.draw(&mut app, *START).unwrap();
    assert!(jump(&screen).is_some(), "the menu took Esc");
    assert_eq!(input(&mut app, &mut screen, esc.clone(), false), None);
    screen.draw(&mut app, *START).unwrap();
    assert_eq!(jump(&screen), None);
    assert_eq!(
        input(&mut app, &mut screen, esc, false),
        Some(Command::Cancel)
    );
}

#[test]
fn the_menu_and_a_list_draw_over_the_conversation_which_stays_where_it_was() {
    let (mut screen, mut app) = fullscreen(60, 30, &paragraphs(20));
    let before = shown(&screen);
    let rule = before.iter().position(|row| row.starts_with('─')).unwrap();
    let over = |rows: &[String], first: &str| {
        let top = rows.iter().position(|row| row.contains(first)).unwrap();
        assert_eq!(rows[top - 1], "", "a blank row above it: {rows:#?}");
        assert_eq!(rows[..top - 1], before[..top - 1], "{rows:#?}");
        assert!(rows[rule].starts_with('─'), "the input stays: {rows:#?}");
    };
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('/'),
        KeyModifiers::NONE,
    );
    over(&shown(&screen), "Session");
    press(&mut app, &mut screen, KeyCode::Esc, KeyModifiers::NONE);
    press(
        &mut app,
        &mut screen,
        KeyCode::Backspace,
        KeyModifiers::NONE,
    );
    assert_eq!(
        shown(&screen),
        before,
        "closing it left the conversation as it was"
    );
    app.paste("/theme");
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    over(&shown(&screen), "Theme");
    press(&mut app, &mut screen, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(shown(&screen), before);
}

#[test]
fn a_drag_selects_and_copies_on_release_and_ctrl_c_copies_it_again() {
    let (mut screen, mut app) = fullscreen(40, 9, &paragraphs(3));
    let rows = shown(&screen);
    let first = u16::try_from(rows.iter().position(|row| row == "paragraph 2").unwrap()).unwrap();
    drag(&mut app, &mut screen, (4, first), (8, first + 2));
    assert_eq!(clipboard(), "graph 2\n\nparagraph");
    assert!(shown(&screen).contains(&"Copied with test-copy".to_owned()));
    let selected = &screen.terminal.backend().inner().buffer()[(4, first)];
    assert!(selected.modifier.contains(Modifier::REVERSED));
    CLIPBOARD.with(|clipboard| clipboard.replace(Some(String::new())));
    let ctrl_c = TerminalEvent::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(
        input(&mut app, &mut screen, ctrl_c.clone(), false),
        None,
        "it copied instead of quitting"
    );
    assert_eq!(clipboard(), "graph 2\n\nparagraph");
    assert_eq!(input(&mut app, &mut screen, ctrl_c.clone(), false), None);
    assert_eq!(
        input(&mut app, &mut screen, ctrl_c, false),
        Some(Command::Quit),
        "the selection went with the copy, so Ctrl+C on an empty input asked and quit"
    );
}

#[test]
fn ctrl_c_while_a_copy_says_so_is_the_copy_you_meant_and_after_it_cancels() {
    let (mut screen, mut app, row) = drafted(80, "");
    app.apply(&turn_started());
    let ctrl_c = TerminalEvent::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    // Copies from a row that then changes under the notice, which takes the
    // selection.
    let copied = |screen: &mut Screen<TestBackend>, app: &mut App, mode| {
        screen.draw(app, *START).unwrap();
        drag(app, screen, (0, row + 1), (9, row + 1));
        assert_eq!(status_row(screen), "Copied with test-copy");
        app.apply(&record(RecordBody::Mode(ModeSet { mode })));
    };
    copied(&mut screen, &mut app, PermissionMode::Ask);
    screen.draw(&mut app, after(1900)).unwrap();
    CLIPBOARD.with(|clipboard| clipboard.replace(Some(String::new())));
    assert_eq!(input(&mut app, &mut screen, ctrl_c.clone(), false), None);
    assert_eq!(clipboard(), "", "nothing was left to copy again");
    assert_eq!(
        input(&mut app, &mut screen, ctrl_c.clone(), false),
        Some(Command::Cancel),
        "the first took the notice with it"
    );
    copied(&mut screen, &mut app, PermissionMode::Allow);
    screen.draw(&mut app, after(2100)).unwrap();
    assert_eq!(
        input(&mut app, &mut screen, ctrl_c.clone(), false),
        Some(Command::Cancel)
    );
    failed_paste(&mut app, &mut screen);
    assert_eq!(
        input(&mut app, &mut screen, ctrl_c, false),
        Some(Command::Cancel),
        "no copy, so nothing else it could mean"
    );
}

#[test]
fn ctrl_c_after_the_one_that_copied_a_selection_again_cancels() {
    let (mut screen, mut app) = fullscreen(40, 9, &paragraphs(3));
    app.apply(&turn_started());
    drag(&mut app, &mut screen, (0, 1), (5, 2));
    let ctrl_c = TerminalEvent::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    CLIPBOARD.with(|clipboard| clipboard.replace(Some(String::new())));
    assert_eq!(input(&mut app, &mut screen, ctrl_c.clone(), false), None);
    assert_ne!(clipboard(), "", "it copied the selection again");
    assert_eq!(
        input(&mut app, &mut screen, ctrl_c, false),
        Some(Command::Cancel)
    );
}

#[test]
fn ctrl_c_under_a_drags_copy_the_terminal_was_sent_is_taken_once() {
    let (mut screen, mut app) = fullscreen(80, 9, &paragraphs(3));
    app.apply(&turn_started());
    let sent = Copied::Terminal(NoProgram::Missing(Some("xclip")));
    let view = screen.conversation.as_mut().unwrap();
    view.notify_copy(&sent, true);
    screen.draw(&mut app, *START).unwrap();
    screen.draw(&mut app, after(5900)).unwrap();
    let ctrl_c = TerminalEvent::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(input(&mut app, &mut screen, ctrl_c.clone(), false), None);
    assert_eq!(
        input(&mut app, &mut screen, ctrl_c, false),
        Some(Command::Cancel)
    );
}

#[test]
fn ctrl_c_while_a_copy_says_so_neither_asks_to_exit_nor_clears_the_draft() {
    let (mut screen, mut app, row) = drafted(60, "hello");
    drag(&mut app, &mut screen, (0, row + 1), (9, row + 1));
    let ask = PermissionMode::Ask;
    app.apply(&record(RecordBody::Mode(ModeSet { mode: ask })));
    screen.draw(&mut app, *START).unwrap();
    let ctrl_c = KeyCode::Char('c');
    press(&mut app, &mut screen, ctrl_c, KeyModifiers::CONTROL);
    assert_eq!(shown(&screen)[usize::from(row)], "❯ hello");
    assert_ne!(status_row(&screen), "Press Ctrl+C again to exit");
}

/// The first row of the input, under the rule.
fn input_row(screen: &Screen<TestBackend>) -> u16 {
    let rows = shown(screen);
    let rule = rows.iter().rposition(|row| row.starts_with('─')).unwrap();
    u16::try_from(rule + 1).unwrap()
}

/// The cells drawn reversed, as (column, row).
fn reversed(screen: &Screen<TestBackend>) -> Vec<(u16, u16)> {
    let buffer = screen.terminal.backend().inner().buffer();
    let cells = buffer.area.positions();
    cells
        .filter(|&at| buffer[at].modifier.contains(Modifier::REVERSED))
        .map(|at| (at.x, at.y))
        .collect()
}

/// A session with `draft` typed, and the row its text starts on.
fn drafted(width: u16, draft: &str) -> (Screen<TestBackend>, App, u16) {
    let (mut screen, mut app) = fullscreen(width, 12, &paragraphs(1));
    app.paste(draft);
    screen.draw(&mut app, *START).unwrap();
    let row = input_row(&screen);
    (screen, app, row)
}

#[test]
fn a_drag_in_the_input_copies_the_draft_and_typing_clears_it() {
    let (mut screen, mut app, row) = drafted(40, "run three agents");
    drag(&mut app, &mut screen, (6, row), (10, row));
    assert_eq!(clipboard(), "three");
    assert_eq!(status_row(&screen), "Copied with test-copy");
    let marked: Vec<_> = (6..=10).map(|column| (column, row)).collect();
    assert_eq!(reversed(&screen), marked);
    CLIPBOARD.with(|clipboard| clipboard.replace(Some(String::new())));
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    );
    assert_eq!(clipboard(), "three", "Ctrl+C copied it again");
    let left = shown(&screen)[usize::from(row)].clone();
    assert_eq!(left, "❯ run three agents", "and left the draft");
    drag(&mut app, &mut screen, (6, row), (10, row));
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('!'),
        KeyModifiers::NONE,
    );
    assert_eq!(reversed(&screen), []);
    assert_eq!(shown(&screen)[usize::from(row)], "❯ run three agents!");
}

#[test]
fn a_drag_over_the_whole_draft_joins_wrapped_rows_and_keeps_its_own_lines() {
    let draft = "one two three four five sixseveneightnineteneleven\nnext  line\n\nlast";
    let (mut screen, mut app, row) = drafted(20, draft);
    assert!(shown(&screen)[usize::from(row)..].contains(&"  next  line".to_owned()));
    let last = shown(&screen)
        .iter()
        .position(|row| row == "  last")
        .unwrap();
    let last = u16::try_from(last).unwrap();
    drag(&mut app, &mut screen, (0, row), (19, last));
    assert_eq!(clipboard(), draft);
    assert!(
        reversed(&screen).iter().all(|&(column, _)| column >= 2),
        "the prompt and hang aren't marked"
    );
    drag(&mut app, &mut screen, (3, last), (6, row));
    assert_eq!(clipboard(), draft[4..].trim_end_matches("st"), "dragged up");
}

#[test]
fn a_wide_character_in_the_draft_is_copied_from_its_first_cell() {
    let (mut screen, mut app, row) = drafted(40, "a\u{754C}bc");
    drag(&mut app, &mut screen, (3, row), (5, row));
    assert_eq!(clipboard(), "\u{754C}b");
}

#[test]
fn a_drag_stays_in_the_part_it_began_in() {
    let (mut screen, mut app, row) = drafted(40, "first line\nsecond line");
    drag(&mut app, &mut screen, (4, row + 1), (8, 0));
    assert_eq!(
        clipboard(),
        "line\nsec",
        "it stops at the draft's first row"
    );
    drag(&mut app, &mut screen, (8, row), (7, row + 2));
    assert_eq!(clipboard(), "line\nsecond", "and at its last");
    drag(&mut app, &mut screen, (0, 0), (39, row + 1));
    assert_eq!(clipboard().lines().next(), Some("paragraph 1"));
    assert!(!clipboard().contains("line"), "{}", clipboard());
    assert!(reversed(&screen).iter().all(|&(_, y)| y < row));
}

#[test]
fn a_click_in_the_input_or_a_drag_over_an_empty_one_copies_nothing() {
    CLIPBOARD.with(|clipboard| clipboard.replace(None));
    let (mut screen, mut app, row) = drafted(40, "hello");
    drag(&mut app, &mut screen, (4, row), (4, row));
    assert_eq!(reversed(&screen), []);
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    );
    drag(&mut app, &mut screen, (2, row), (9, row));
    assert_eq!(CLIPBOARD.with(|clipboard| clipboard.borrow().clone()), None);
}

#[test]
fn a_key_in_the_draft_is_copied_as_the_marker() {
    let mut redactor = openclank_core::redact::Redactor::new();
    redactor.add_key("abcdefgh-1234").unwrap();
    let mut backend = TestBackend::new(60, 10);
    backend.set_cursor_position(Position::new(0, 1)).unwrap();
    let size = backend.size().unwrap();
    let mut app = App::new(Arc::new(redactor));
    let mut screen = Screen::start(&app, backend, size, 3, TestBackend::clone).unwrap();
    app.paste("use abcdefgh-1234 now");
    screen.draw(&mut app, *START).unwrap();
    let row = input_row(&screen);
    drag(&mut app, &mut screen, (2, row), (50, row));
    assert_eq!(clipboard(), "use [REDACTED:credential] now");
}

#[test]
fn a_drag_on_the_status_line_copies_it_and_nothing_above() {
    let (mut screen, mut app, row) = drafted(60, "hello");
    let status = status_row(&screen);
    let last = row + 1;
    drag(&mut app, &mut screen, (0, last), (59, last));
    assert_eq!(clipboard(), status, "trailing spaces are left out");
    assert_eq!(status_row(&screen), "Copied with test-copy");
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    );
    assert_eq!(clipboard(), status, "Ctrl+C copied it again");
    press(&mut app, &mut screen, KeyCode::Left, KeyModifiers::NONE);
    drag(&mut app, &mut screen, (3, last), (0, 0));
    assert_eq!(clipboard(), status.chars().take(4).collect::<String>());
    press(&mut app, &mut screen, KeyCode::End, KeyModifiers::NONE);
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    );
    assert_eq!(shown(&screen)[usize::from(row)], "❯");
    let status = status_row(&screen);
    drag(&mut app, &mut screen, (0, last), (59, 0));
    assert_eq!(clipboard(), status, "nor the empty input");
}

#[test]
fn a_drag_over_a_list_copies_what_it_shows_not_what_it_covers() {
    let (mut screen, mut app) = fullscreen(60, 30, &paragraphs(20));
    press(&mut app, &mut screen, KeyCode::PageUp, KeyModifiers::NONE);
    app.paste("/theme");
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    let rows = shown(&screen);
    let at = rows.iter().position(|row| row.contains("Theme")).unwrap();
    let row = u16::try_from(at).unwrap();
    drag(&mut app, &mut screen, (0, row), (59, row + 2));
    assert_eq!(clipboard(), rows[at..=at + 2].join("\n"));
    assert!(reversed(&screen).contains(&(0, row)));
    let foot = input_row(&screen) - 3;
    drag(&mut app, &mut screen, (0, foot), (59, foot));
    assert_eq!(clipboard(), rows[usize::from(foot)], "not a jump");
    drag(&mut app, &mut screen, (0, row - 3), (59, row + 2));
    assert_eq!(
        clipboard().trim_end(),
        rows[at - 3..at - 1].join("\n").trim_end(),
        "a drag from the conversation stops where the list begins"
    );
}

#[test]
fn a_drag_on_a_question_copies_it_and_leaves_it_open() {
    let (mut screen, mut app) = fullscreen(60, 20, &paragraphs(2));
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
        reason: String::new(),
        call: 0,
    })));
    screen.draw(&mut app, *START).unwrap();
    let rows = shown(&screen);
    let at = rows
        .iter()
        .position(|row| row.contains("Make this change?"));
    let at = at.unwrap();
    let row = u16::try_from(at).unwrap();
    drag(&mut app, &mut screen, (0, row), (59, row + 2));
    assert_eq!(clipboard(), "Make this change?\n❯ Yes (y)\n  No (n)");
    assert!(app.question().is_some());
}

#[test]
fn text_that_changes_during_a_drag_is_copied_as_it_was_at_the_press() {
    let (mut screen, mut app, row) = drafted(60, "hello");
    let (last, before) = (row + 1, status_row(&screen));
    let down = MouseEventKind::Down(MouseButton::Left);
    mouse(&mut app, &mut screen, down, (0, last));
    app.apply(&turn_started());
    let held = MouseEventKind::Drag(MouseButton::Left);
    mouse(&mut app, &mut screen, held, (59, last));
    assert_ne!(status_row(&screen), before);
    let up = MouseEventKind::Up(MouseButton::Left);
    mouse(&mut app, &mut screen, up, (59, last));
    assert_eq!(clipboard(), before);
}

#[test]
fn a_finished_selection_on_the_status_line_goes_when_the_line_changes() {
    let (mut screen, mut app, row) = drafted(60, "hello");
    drag(&mut app, &mut screen, (0, row + 1), (9, row + 1));
    screen.draw(&mut app, after(3000)).unwrap();
    assert!(reversed(&screen).contains(&(0, row + 1)), "past the notice");
    app.apply(&turn_started());
    CLIPBOARD.with(|clipboard| clipboard.replace(Some("kept".to_owned())));
    screen.draw(&mut app, after(3000)).unwrap();
    assert_eq!(reversed(&screen), []);
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    );
    assert_eq!(clipboard(), "kept", "nothing is selected to copy again");
}

#[test]
fn a_resize_ends_a_drag_on_the_status_line() {
    let (mut screen, mut app, row) = drafted(60, "hello");
    CLIPBOARD.with(|clipboard| clipboard.replace(Some("kept".to_owned())));
    let left = MouseButton::Left;
    let last = row + 1;
    mouse(&mut app, &mut screen, MouseEventKind::Down(left), (0, last));
    mouse(
        &mut app,
        &mut screen,
        MouseEventKind::Drag(left),
        (50, last),
    );
    screen.terminal.backend_mut().inner_mut().resize(30, 6);
    screen.draw(&mut app, *START).unwrap();
    assert_eq!(reversed(&screen), []);
    mouse(&mut app, &mut screen, MouseEventKind::Up(left), (20, 5));
    assert_eq!(clipboard(), "kept");
}

#[test]
fn a_drag_ends_above_the_jump_row_and_the_rule() {
    let (mut screen, mut app) = fullscreen(60, 12, &paragraphs(20));
    press(&mut app, &mut screen, KeyCode::PageUp, KeyModifiers::NONE);
    let rows = shown(&screen);
    let at = rows.iter().position(|row| row.contains(JUMP)).unwrap();
    let foot = u16::try_from(at).unwrap();
    drag(&mut app, &mut screen, (0, 0), (59, foot));
    assert_eq!(clipboard().trim_end(), rows[..at].join("\n").trim_end());
    app.paste("/theme");
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    let rows = shown(&screen);
    let at = rows.iter().position(|row| row.contains("Theme")).unwrap();
    let top = u16::try_from(at).unwrap();
    let rule = input_row(&screen) - 1;
    drag(&mut app, &mut screen, (0, top), (59, rule));
    let list = rows[at..usize::from(rule)].join("\n");
    assert_eq!(clipboard().trim_end(), list.trim_end());
}

#[test]
fn the_conversation_and_the_draft_keep_the_presses_on_them() {
    let sentence = "one two three four five six seven eight nine ten";
    let (mut screen, mut app) = fullscreen(24, 14, &format!("{sentence}\n\nlast"));
    app.paste(sentence);
    screen.draw(&mut app, *START).unwrap();
    let row = input_row(&screen);
    drag(&mut app, &mut screen, (0, row), (23, row + 2));
    assert_eq!(clipboard(), sentence, "the draft's wrapped rows join");
    drag(&mut app, &mut screen, (0, 0), (23, 1));
    assert_eq!(clipboard(), sentence, "and so do the conversation's");
    let (mut screen, mut app) = fullscreen(24, 10, &paragraphs(20));
    let rows = shown(&screen);
    let foot = rows.iter().position(|row| row == "still stre").unwrap();
    let foot = u16::try_from(foot).unwrap();
    let left = MouseButton::Left;
    mouse(&mut app, &mut screen, MouseEventKind::Down(left), (9, foot));
    for _ in 0..4 {
        wheel(&mut app, &mut screen, MouseEventKind::ScrollUp);
    }
    let top = shown(&screen)[0].clone();
    mouse(&mut app, &mut screen, MouseEventKind::Drag(left), (0, 0));
    mouse(&mut app, &mut screen, MouseEventKind::Up(left), (0, 0));
    assert!(clipboard().starts_with(&top), "{}", clipboard());
    assert!(
        clipboard().ends_with("paragraph 20\n\nstill stre"),
        "past the screen"
    );
}

#[test]
fn a_drag_over_blank_cells_leaves_the_clipboard_alone_and_says_nothing() {
    let (mut screen, mut app, row) = drafted(60, "hello");
    CLIPBOARD.with(|clipboard| clipboard.replace(Some("kept".to_owned())));
    let status = status_row(&screen);
    for (from, to) in [
        ((30, 0), (50, 1)),
        ((30, row), (50, row)),
        ((55, row + 1), (59, row + 1)),
    ] {
        drag(&mut app, &mut screen, from, to);
        assert_eq!(clipboard(), "kept");
        assert_eq!(status_row(&screen), status);
        assert_eq!(reversed(&screen), []);
    }
}

#[test]
fn a_drag_on_the_search_line_copies_it_with_a_wide_character_whole() {
    let (mut screen, mut app) = fullscreen(60, 12, &paragraphs(20));
    press(&mut app, &mut screen, KeyCode::PageUp, KeyModifiers::NONE);
    assert!(jump(&screen).is_some());
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('f'),
        KeyModifiers::CONTROL,
    );
    for typed in ['\u{754C}', 'g'] {
        press(
            &mut app,
            &mut screen,
            KeyCode::Char(typed),
            KeyModifiers::NONE,
        );
    }
    let scrolled = shown(&screen)[0].clone();
    let foot = input_row(&screen) - 3;
    drag(&mut app, &mut screen, (0, foot), (8, foot));
    assert_eq!(clipboard(), "Find: \u{754C}g");
    assert_eq!(shown(&screen)[0], scrolled, "not a jump");
}

/// The status row, the screen's last.
fn status_row(screen: &Screen<TestBackend>) -> String {
    shown(screen).pop().unwrap()
}

#[test]
fn a_copy_says_so_on_the_status_row_and_leaves_the_conversation_where_it_was() {
    let (mut screen, mut app) = fullscreen(40, 9, &paragraphs(6));
    let before = shown(&screen);
    drag(&mut app, &mut screen, (0, 1), (5, 2));
    let after = shown(&screen);
    let status = after.len() - 1;
    assert_eq!(after[0], before[0], "the conversation scrolled");
    assert_eq!(after[..status], before[..status]);
    assert_eq!(after[status], "Copied with test-copy");
}

#[test]
fn the_mouse_moving_right_after_a_copy_leaves_the_notice_shown() {
    let (mut screen, mut app) = fullscreen(40, 9, &paragraphs(6));
    drag(&mut app, &mut screen, (0, 1), (5, 2));
    mouse(&mut app, &mut screen, MouseEventKind::Moved, (10, 3));
    assert_eq!(status_row(&screen), "Copied with test-copy");
}

#[test]
fn the_notice_goes_two_seconds_after_it_shows_with_one_redraw() {
    let (mut screen, mut app) = fullscreen(40, 9, &paragraphs(6));
    let status = status_row(&screen);
    drag(&mut app, &mut screen, (0, 1), (5, 2));
    assert!(!screen.notice_ended(after(1900)));
    screen.draw(&mut app, after(1900)).unwrap();
    assert_eq!(status_row(&screen), "Copied with test-copy");
    assert!(screen.notice_ended(after(2100)));
    screen.draw(&mut app, after(2100)).unwrap();
    assert_eq!(status_row(&screen), status);
    assert!(!screen.notice_ended(after(2200)), "it redraws again");
}

/// What the status row says after [`failed_paste`].
const FAILED_PASTE: &str = "Couldn't paste: install wl-clipboard, or paste with Ctrl+Shift+V";

/// A right click with no clipboard program to paste from.
fn failed_paste(app: &mut App, screen: &mut Screen<TestBackend>) {
    CLIPBOARD.with(|clipboard| clipboard.replace(None));
    let right = MouseEventKind::Down(MouseButton::Right);
    mouse(app, screen, right, (2, 3));
    CLIPBOARD.with(|clipboard| clipboard.replace(Some(String::new())));
    assert_eq!(status_row(screen), FAILED_PASTE);
}

#[test]
fn a_warning_stays_its_time_while_you_type() {
    let (mut screen, mut app) = fullscreen(80, 8, &paragraphs(3));
    failed_paste(&mut app, &mut screen);
    for (typed, modifiers) in [('H', KeyModifiers::SHIFT), ('i', KeyModifiers::NONE)] {
        press(&mut app, &mut screen, KeyCode::Char(typed), modifiers);
    }
    assert_eq!(status_row(&screen), FAILED_PASTE);
    let row = usize::from(input_row(&screen));
    assert_eq!(shown(&screen)[row], "❯ Hi");
    screen.draw(&mut app, after(5900)).unwrap();
    assert_eq!(status_row(&screen), FAILED_PASTE);
    screen.draw(&mut app, after(6100)).unwrap();
    assert_ne!(status_row(&screen), FAILED_PASTE);
}

#[test]
fn a_key_that_types_nothing_uncovers_the_status_row() {
    let (mut screen, mut app) = fullscreen(80, 8, &paragraphs(3));
    let ask = PermissionMode::Ask;
    app.apply(&record(RecordBody::Mode(ModeSet { mode: ask })));
    screen.draw(&mut app, *START).unwrap();
    let status = status_row(&screen);
    assert!(status.contains("ask"), "{status}");
    for (code, modifiers) in [
        (KeyCode::BackTab, KeyModifiers::SHIFT),
        (KeyCode::Char('x'), KeyModifiers::ALT),
    ] {
        failed_paste(&mut app, &mut screen);
        press(&mut app, &mut screen, code, modifiers);
        assert_eq!(status_row(&screen), status, "{code:?}");
    }
    failed_paste(&mut app, &mut screen);
    let ctrl_c = KeyCode::Char('c');
    press(&mut app, &mut screen, ctrl_c, KeyModifiers::CONTROL);
    assert_eq!(status_row(&screen), "Press Ctrl+C again to exit");
}

#[test]
fn a_typed_character_clears_how_a_copy_went() {
    let (mut screen, mut app) = fullscreen(80, 8, &paragraphs(3));
    let status = status_row(&screen);
    drag(&mut app, &mut screen, (0, 1), (5, 2));
    assert_eq!(status_row(&screen), "Copied with test-copy");
    let typed = KeyCode::Char('x');
    press(&mut app, &mut screen, typed, KeyModifiers::NONE);
    assert!(!status_row(&screen).contains("Copied"));
    press(
        &mut app,
        &mut screen,
        KeyCode::Backspace,
        KeyModifiers::NONE,
    );
    assert_eq!(status_row(&screen), status);
}

#[test]
fn a_copy_joins_the_rows_a_line_was_wrapped_into_and_keeps_real_breaks() {
    let line = "git commit --message 'a message long enough to wrap twice'";
    let item = "- one two three four five six seven";
    let (mut screen, mut app) = fullscreen(24, 20, &format!("{line}\n\n{item}\n\nend\n\n"));
    let rows = shown(&screen);
    let first = rows
        .iter()
        .position(|row| row.starts_with("git commit"))
        .unwrap();
    assert!(rows[first + 2].ends_with("twice'"), "three rows: {rows:#?}");
    let last = u16::try_from(first + 2).unwrap();
    drag(
        &mut app,
        &mut screen,
        (0, u16::try_from(first).unwrap()),
        (23, last),
    );
    assert_eq!(clipboard(), line);
    let bullet = rows
        .iter()
        .position(|row| row.starts_with("• one"))
        .unwrap();
    let end = rows.iter().position(|row| row == "end").unwrap();
    drag(
        &mut app,
        &mut screen,
        (0, u16::try_from(bullet).unwrap()),
        (5, u16::try_from(end).unwrap()),
    );
    assert_eq!(clipboard(), "• one two three four five six seven\n\nend");
}

#[test]
fn a_click_selects_nothing_and_a_right_click_pastes_into_the_input() {
    let (mut screen, mut app) = fullscreen(40, 8, &paragraphs(3));
    CLIPBOARD.with(|clipboard| clipboard.replace(Some("from the clipboard".to_owned())));
    mouse(
        &mut app,
        &mut screen,
        MouseEventKind::Down(MouseButton::Left),
        (2, 0),
    );
    mouse(
        &mut app,
        &mut screen,
        MouseEventKind::Up(MouseButton::Left),
        (2, 0),
    );
    assert_eq!(clipboard(), "from the clipboard");
    mouse(
        &mut app,
        &mut screen,
        MouseEventKind::Down(MouseButton::Right),
        (2, 7),
    );
    assert!(
        shown(&screen)
            .iter()
            .any(|row| row.ends_with("from the clipboard")),
        "{:#?}",
        shown(&screen)
    );
}

#[test]
fn a_right_click_with_no_clipboard_program_says_what_to_install_and_a_bracketed_paste_still_arrives()
 {
    let (mut screen, mut app) = fullscreen(80, 8, &paragraphs(3));
    CLIPBOARD.with(|clipboard| clipboard.replace(None));
    mouse(
        &mut app,
        &mut screen,
        MouseEventKind::Down(MouseButton::Right),
        (2, 3),
    );
    assert!(
        shown(&screen).contains(
            &"Couldn't paste: install wl-clipboard, or paste with Ctrl+Shift+V".to_owned()
        ),
        "{:#?}",
        shown(&screen)
    );
    let pasted = "first line\nsecond line";
    input(
        &mut app,
        &mut screen,
        TerminalEvent::Paste(pasted.to_owned()),
        false,
    );
    screen.draw(&mut app, *START).unwrap();
    let shown = shown(&screen);
    assert!(
        shown.iter().any(|row| row.ends_with("first line")),
        "{shown:#?}"
    );
    assert!(
        shown.iter().any(|row| row.ends_with("second line")),
        "{shown:#?}"
    );
    CLIPBOARD.with(|clipboard| clipboard.replace(Some(String::new())));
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
        reason: String::new(),
        call: 0,
    })));
    screen.terminal.backend_mut().inner_mut().resize(50, 14);
    screen.draw(&mut app, *START).unwrap();
    let text = shown(&screen).join("\n");
    for line in ["Make this change?", "❯ Yes (y)", "No (n)", JUMP] {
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
    let (mut screen, mut app) = fullscreen(40, 9, &paragraphs(3));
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
fn whats_folded_while_scrolled_up_is_no_new_message() {
    use openclank_core::frontend::{EventKind, View};
    let (mut screen, app) = fullscreen(50, 10, "");
    let mut app = app.with_view(View::Minimal);
    app.apply(&delta(1, &paragraphs(20)));
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "t".to_owned(),
        tool: "todo".to_owned(),
        args_display: String::new(),
    })));
    screen.draw(&mut app, *START).unwrap();
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    app.apply(&crate::testing::todo(5, &[("parse", "done")]));
    app.apply(&crate::testing::event(EventKind::Change {
        op: Seq(5),
        display: "Todo\n[x] parse".to_owned(),
    }));
    screen.draw(&mut app, *START).unwrap();
    // The end of the reply before the list is the one message.
    assert_eq!(
        jump(&screen).as_deref(),
        Some("↓ Jump to bottom · 1 new message")
    );
}

#[test]
fn ctrl_o_shows_a_folded_reply_and_folds_it_again_on_either_screen() {
    use openclank_core::frontend::View;
    use openclank_core::record::{Delegated, SessionId, TurnEnd};
    let started = record(RecordBody::Delegated(Delegated {
        op: Seq(5),
        child: SessionId::generate(),
        agent: "explorer".to_owned(),
        label: "explorer-1".to_owned(),
    }));
    let events = [
        started,
        turn_started(),
        delta(1, "explorer-1 is still at work.\n\n"),
        delta(1, "It will take a minute."),
        crate::testing::turn_finished(TurnEnd::Completed),
    ];
    for setting in [Setting::Fullscreen, Setting::Scrollback] {
        let mut app = App::new(Arc::default())
            .with_screen(setting)
            .with_view(View::Minimal);
        let backend = TestBackend::new(60, 20);
        let size = backend.size().unwrap();
        let mut screen = Screen::start(&app, backend, size, 3, TestBackend::clone).unwrap();
        let times = |screen: &Screen<TestBackend>, said: &str| {
            everything(screen, &[]).join("\n").matches(said).count()
        };
        for event in &events {
            app.apply(event);
            screen.draw(&mut app, *START).unwrap();
            assert_eq!(times(&screen, "still at work"), 0, "{setting:?}");
            assert_eq!(times(&screen, "a minute"), 0, "{setting:?}");
        }
        for shown in [1, 0, 1] {
            press(
                &mut app,
                &mut screen,
                KeyCode::Char('o'),
                KeyModifiers::CONTROL,
            );
            assert_eq!(times(&screen, "still at work"), shown, "{setting:?}");
            assert_eq!(times(&screen, "a minute"), shown, "{setting:?}");
        }
    }
}

#[test]
fn ctrl_o_expands_and_collapses_a_long_result_in_place() {
    let (mut screen, mut app) = fullscreen(60, 20, &paragraphs(1));
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "c".to_owned(),
        tool: "shell".to_owned(),
        args_display: String::new(),
    })));
    app.apply(&record(RecordBody::ToolOutcome(
        openclank_core::record::ToolOutcome {
            op: Seq(5),
            status: openclank_core::record::ToolStatus::Ok,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 1,
            result: "one\ntwo\nthree\nfour\nfive".into(),
            edit: None,
        },
    )));
    screen.draw(&mut app, *START).unwrap();
    assert!(shown(&screen).contains(&"… +2 lines (ctrl+o to expand)".to_owned()));
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    );
    assert!(
        shown(&screen).contains(&"five".to_owned()),
        "{:#?}",
        shown(&screen)
    );
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    );
    assert!(!shown(&screen).contains(&"five".to_owned()));
}

#[test]
fn starting_leaves_the_main_screen_as_it_was() {
    let lines: Vec<String> = (1..=6).map(|n| format!("$ shell line {n}")).collect();
    let mut backend = TestBackend::with_lines(lines.clone());
    backend.set_cursor_position(Position::new(0, 5)).unwrap();
    let size = backend.size().unwrap();
    let mut app = App::new(Arc::default());
    let mut screen = Screen::start(&app, backend, size, 3, TestBackend::clone).unwrap();
    screen.draw(&mut app, *START).unwrap();
    screen
        .terminal
        .backend_mut()
        .inner_mut()
        .leave_fullscreen(None)
        .unwrap();
    assert_eq!(shown(&screen), lines);
}

#[test]
fn starting_and_resizing_never_ask_where_the_cursor_is() {
    let backend = Scripted::new(40, 8);
    let size = backend.size().unwrap();
    let mut app = App::new(Arc::default());
    app.apply(&delta(1, &paragraphs(3)));
    let mut screen = Screen::start(&app, backend, size, 3, Scripted::clone).unwrap();
    screen.draw(&mut app, *START).unwrap();
    Scripted::report(&screen, &[Size::new(30, 6)]);
    screen.draw(&mut app, *START).unwrap();
    let log = screen.terminal.backend().inner().log.borrow().clone();
    assert!(log.contains(&Sent::Fullscreen), "{log:?}");
    assert!(log.contains(&Sent::Output), "{log:?}");
    assert!(!log.contains(&Sent::Query), "{log:?}");
}

#[test]
fn leaving_the_fullscreen_view_brings_back_the_main_screen_and_says_how_to_continue() {
    let (mut screen, _) = fullscreen(60, 8, &paragraphs(3));
    screen.leave(Some(CONTINUE)).unwrap();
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
    undo(&mut restored, Some(CONTINUE)).unwrap();
    assert!(restored.starts_with(&quitting), "{restored:?}");
    let mut again = Vec::new();
    undo(&mut again, Some(CONTINUE)).unwrap();
    assert_eq!(
        &restored[quitting.len()..],
        &again[..],
        "the view is left once"
    );
}

#[test]
fn a_list_too_tall_to_draw_whole_keeps_its_selection_in_view() {
    /// A configuration file holding nothing.
    struct Empty;

    impl crate::settings::Personal for Empty {
        fn read(&self) -> Result<crate::settings::Values, String> {
            Ok(crate::settings::Values::default())
        }

        fn save(&self, _: &crate::settings::Change) -> Result<(), String> {
            Ok(())
        }

        fn change_servers(&self, _: &[String]) -> Result<crate::settings::ServersChanged, String> {
            Err(String::new())
        }
    }

    let (mut screen, app) = fullscreen(44, 14, &paragraphs(3));
    let mut app = app.with_personal(Box::new(Empty));
    app.paste("/config");
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    for (key, selected) in [
        (None, "❯ Default model"),
        (Some(KeyCode::Down), "❯ Default mode"),
        (Some(KeyCode::End), "❯ Agents at once"),
    ] {
        if let Some(key) = key {
            press(&mut app, &mut screen, key, KeyModifiers::NONE);
        }
        let rows = shown(&screen);
        assert!(
            rows.iter().any(|row| row.starts_with(selected)),
            "{selected}: {rows:#?}"
        );
    }
}

#[test]
fn resumes_list_fits_80_by_24_and_44_by_14() {
    /// Three sessions, last used an hour, a day and three days ago.
    struct Folder;

    impl crate::resume::Sessions for Folder {
        fn list(&self) -> io::Result<Vec<crate::resume::Resumable>> {
            let now = std::time::SystemTime::now();
            Ok([
                (1, "fix the retry test that fails on Windows"),
                (25, "continue"),
                (73, "add jitter to the retry backoff"),
            ]
            .into_iter()
            .zip(1u64..)
            .map(|((hours, first), number)| crate::resume::Resumable {
                id: format!("019a6d0e-7c00-7000-8000-{number:012}")
                    .parse()
                    .unwrap(),
                used: Some(now - Duration::from_secs(3600 * hours)),
                first: first.to_owned(),
                last: Some("now run clippy and open the pull request".to_owned()),
                fork: false,
            })
            .collect())
        }

        fn held(&self, _: openclank_core::record::SessionId) -> bool {
            false
        }

        fn claimed(&self) -> bool {
            false
        }
    }

    for (width, height) in [(80, 24), (44, 14)] {
        let (mut screen, app) = fullscreen(width, height, &paragraphs(3));
        let mut app = app.with_sessions(Box::new(Folder));
        app.paste("/resume");
        press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
        for c in "retry".chars() {
            press(&mut app, &mut screen, KeyCode::Char(c), KeyModifiers::NONE);
        }
        insta::assert_snapshot!(
            format!("resume_{width}x{height}"),
            shown(&screen).join("\n")
        );
    }
}

#[test]
fn an_agents_thread_scrolls_in_the_conversations_place_under_its_name_and_esc_goes_back() {
    use openclank_core::record::{Delegated, SessionId};
    let (mut screen, mut app) = fullscreen(44, 14, &paragraphs(20));
    let child: SessionId = "019a6d0e-7c00-7000-8000-0000000000c1".parse().unwrap();
    app.apply(&record(RecordBody::Delegated(Delegated {
        op: Seq(5),
        child,
        agent: "explorer".to_owned(),
        label: "explorer-1".to_owned(),
    })));
    let lines: Vec<String> = (1..=40).map(|n| format!("thread line {n}")).collect();
    let mut said = delta(1, &lines.join("\n\n"));
    said.session = child;
    app.apply(&said);
    press(&mut app, &mut screen, KeyCode::PageUp, KeyModifiers::NONE);
    let place = shown(&screen);
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('t'),
        KeyModifiers::CONTROL,
    );
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    let thread = shown(&screen);
    assert!(
        thread[0].starts_with("Esc returns, Ctrl+C stops it · explorer-1"),
        "{thread:#?}"
    );
    assert!(
        thread.iter().any(|row| row.starts_with("thread line 40")),
        "it opens at its newest row: {thread:#?}"
    );
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    let top = shown(&screen);
    assert!(
        top[0].starts_with("Esc returns, Ctrl+C stops it · explorer-1"),
        "{top:#?}"
    );
    assert!(
        top.iter().any(|row| row.starts_with("thread line 1")),
        "{top:#?}"
    );
    press(&mut app, &mut screen, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(shown(&screen), place, "the conversation is where it was");
}

#[test]
fn ctrl_o_expands_and_collapses_a_long_result_in_a_thread() {
    use openclank_core::record::{Delegated, SessionId, ToolOutcome, ToolStatus};
    let (mut screen, mut app) = fullscreen(60, 20, &paragraphs(1));
    let child: SessionId = "019a6d0e-7c00-7000-8000-0000000000c1".parse().unwrap();
    let in_child = |body| {
        let mut event = record(body);
        event.session = child;
        if let openclank_core::frontend::EventKind::Record(appended) = &mut event.kind {
            appended.record.session = child;
        }
        event
    };
    app.apply(&record(RecordBody::Delegated(Delegated {
        op: Seq(5),
        child,
        agent: "explorer".to_owned(),
        label: "explorer-1".to_owned(),
    })));
    app.apply(&in_child(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "c".to_owned(),
        tool: "shell".to_owned(),
        args_display: String::new(),
    })));
    app.apply(&in_child(RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(5),
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: None,
        duration_ms: 1,
        result: "one\ntwo\nthree\nfour\nfive".into(),
        edit: None,
    })));
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('t'),
        KeyModifiers::CONTROL,
    );
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    let collapsed = "… +2 lines (ctrl+o to expand)".to_owned();
    assert!(shown(&screen).contains(&collapsed), "{:#?}", shown(&screen));
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    );
    assert!(
        !shown(&screen).contains(&collapsed),
        "{:#?}",
        shown(&screen)
    );
    assert!(shown(&screen).iter().any(|row| row.contains("five")));
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    );
    assert!(shown(&screen).contains(&collapsed));
}

/// The event of a record holding `body` in the session `session`.
fn in_session(session: SessionIdOf, body: RecordBody) -> openclank_core::frontend::Event {
    let mut event = record(body);
    event.session = session;
    if let openclank_core::frontend::EventKind::Record(appended) = &mut event.kind {
        appended.record.session = session;
    }
    event
}

type SessionIdOf = openclank_core::record::SessionId;

/// `name`, a background agent of `child`'s session, with `count` lines.
fn agent(app: &mut App, child: SessionIdOf, name: &str, count: usize) {
    use openclank_core::record::{Delegated, InputSource, InputState, UserInput};
    app.apply(&record(RecordBody::Delegated(Delegated {
        op: Seq(5),
        child,
        agent: "explorer".to_owned(),
        label: name.to_owned(),
    })));
    app.apply(&in_session(
        child,
        RecordBody::UserInput(UserInput {
            text: "Read every file under src and list each retry loop it holds, with the \
                   function it sits in, how many times it tries, and how long it waits"
                .to_owned(),
            source: InputSource::Delegate,
            state: InputState::Immediate,
        }),
    ));
    let lines: Vec<String> = (1..=count).map(|n| format!("{name} line {n}")).collect();
    let mut said = delta(1, &lines.join("\n\n"));
    said.session = child;
    app.apply(&said);
}

#[test]
fn a_long_task_keeps_its_threads_heading_to_one_row() {
    let (mut screen, mut app) = fullscreen(44, 14, &paragraphs(3));
    let child = "019a6d0e-7c00-7000-8000-0000000000c1".parse().unwrap();
    agent(&mut app, child, "explorer-1", 40);
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('t'),
        KeyModifiers::CONTROL,
    );
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    let rows = shown(&screen);
    assert!(
        rows[0].starts_with("Esc returns, Ctrl+C stops it · explorer-1"),
        "{rows:#?}"
    );
    assert!(
        !rows[1..].iter().any(|row| row.contains("retry")),
        "{rows:#?}"
    );
}

#[test]
fn a_thread_opened_from_another_opens_at_its_own_newest_row() {
    use openclank_core::record::{ApprovalRequested, ToolCall};
    let (mut screen, mut app) = fullscreen(44, 14, &paragraphs(3));
    let first = "019a6d0e-7c00-7000-8000-0000000000c1".parse().unwrap();
    let second = "019a6d0e-7c00-7000-8000-0000000000c2".parse().unwrap();
    agent(&mut app, first, "explorer-1", 40);
    agent(&mut app, second, "explorer-2", 40);
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('t'),
        KeyModifiers::CONTROL,
    );
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    press(&mut app, &mut screen, KeyCode::Home, KeyModifiers::CONTROL);
    app.apply(&in_session(
        second,
        RecordBody::ToolCall(ToolCall {
            op: Seq(7),
            call_id: "s".to_owned(),
            tool: "shell".to_owned(),
            args_display: String::new(),
        }),
    ));
    app.apply(&in_session(
        second,
        RecordBody::ApprovalRequested(ApprovalRequested {
            op: Seq(7),
            display: "$ make".to_owned(),
            for_session: None,
            always: Vec::new(),
            outside_sandbox: false,
            reason: String::new(),
            call: 0,
        }),
    ));
    screen.draw(&mut app, *START).unwrap();
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('o'),
        KeyModifiers::NONE,
    );
    let rows = shown(&screen);
    assert!(
        rows[0].starts_with("Esc returns, Ctrl+C stops it · explorer-2"),
        "{rows:#?}"
    );
    assert!(
        rows.iter().any(|row| row.starts_with("explorer-2 line 40")),
        "{rows:#?}"
    );
}

#[test]
fn a_drag_on_a_threads_heading_copies_only_the_heading() {
    let (mut screen, mut app) = fullscreen(44, 14, &paragraphs(3));
    let child = "019a6d0e-7c00-7000-8000-0000000000c1".parse().unwrap();
    agent(&mut app, child, "explorer-1", 3);
    let ctrl = KeyModifiers::CONTROL;
    press(&mut app, &mut screen, KeyCode::Char('t'), ctrl);
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    let heading = shown(&screen)[0].clone();
    assert!(heading.contains("Esc returns"), "{heading}");
    drag(&mut app, &mut screen, (0, 0), (43, 5));
    assert_eq!(clipboard(), heading);
}

#[test]
fn output_arriving_during_a_drag_keeps_a_selection_of_rows_that_stay() {
    let (mut screen, mut app) = fullscreen(44, 14, &paragraphs(3));
    let child = "019a6d0e-7c00-7000-8000-0000000000c1".parse().unwrap();
    agent(&mut app, child, "explorer-1", 3);
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('t'),
        KeyModifiers::CONTROL,
    );
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    let rows = shown(&screen);
    let at = rows
        .iter()
        .position(|row| row.starts_with("explorer-1 line 1"))
        .unwrap();
    let row = u16::try_from(at).unwrap();
    mouse(
        &mut app,
        &mut screen,
        MouseEventKind::Down(MouseButton::Left),
        (0, row),
    );
    mouse(
        &mut app,
        &mut screen,
        MouseEventKind::Drag(MouseButton::Left),
        (16, row),
    );
    let mut more = delta(1, "\n\nexplorer-1 line 4");
    more.session = child;
    app.apply(&more);
    screen.draw(&mut app, *START).unwrap();
    mouse(
        &mut app,
        &mut screen,
        MouseEventKind::Up(MouseButton::Left),
        (16, row),
    );
    assert_eq!(clipboard(), "explorer-1 line 1");
}

/// Enter pressed, and the number of the read of changes it asks for.
fn read_asked(app: &mut App, screen: &mut Screen<TestBackend>) -> u64 {
    let enter = TerminalEvent::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let asked = input(app, screen, enter, false);
    screen.draw(app, *START).unwrap();
    match asked {
        Some(Command::ReadChanges { request, .. }) => request,
        other => panic!("not a read: {other:?}"),
    }
}

#[test]
fn a_files_change_scrolls_in_the_conversations_place() {
    use openclank_core::frontend::{ChangesRead, EventKind};
    use openclank_core::workspace::changes::{Change, Content, Shown, Status};
    let (mut screen, mut app) = fullscreen(44, 14, &paragraphs(3));
    app.paste("/diff");
    let list = read_asked(&mut app, &mut screen);
    let file = Change {
        path: "long.txt".to_owned(),
        status: Status::New,
        content: Content::Text {
            added: 3000,
            removed: 0,
        },
    };
    let read = |request, read| crate::testing::event(EventKind::Changes { request, read });
    app.apply(&read(list, ChangesRead::Listed(vec![file])));
    let opened = read_asked(&mut app, &mut screen);
    let text = (1..=3000).fold(String::new(), |text, n| text + &format!("+line {n}\n"));
    app.apply(&read(
        opened,
        ChangesRead::Shown(Shown::Diff { text, cut: false }),
    ));
    screen.draw(&mut app, *START).unwrap();
    let rows = shown(&screen);
    assert!(rows[0].contains("long.txt · 1 of 1"), "{rows:#?}");
    assert_eq!(rows[1], "+ line 1", "opens at its start: {rows:#?}");
    assert!(
        rows.iter().any(|row| row.contains("Jump to bottom")),
        "{rows:#?}"
    );
    for _ in 0..300 {
        press(&mut app, &mut screen, KeyCode::PageDown, KeyModifiers::NONE);
    }
    assert!(
        shown(&screen)
            .iter()
            .any(|row| row.starts_with("+ line 1206")),
        "{:#?}",
        shown(&screen)
    );
    press(&mut app, &mut screen, KeyCode::End, KeyModifiers::CONTROL);
    assert!(
        shown(&screen)
            .iter()
            .any(|row| row.starts_with("+ line 3000")),
        "{:#?}",
        shown(&screen)
    );
    press(&mut app, &mut screen, KeyCode::Esc, KeyModifiers::NONE);
    assert!(
        shown(&screen)
            .iter()
            .any(|row| row.contains("long.txt  new")),
        "back to the list: {:#?}",
        shown(&screen)
    );
}

#[test]
fn an_approval_shows_its_request_in_front_of_an_open_file() {
    use openclank_core::frontend::{ChangesRead, EventKind};
    use openclank_core::record::{ApprovalRequested, ToolCall};
    use openclank_core::workspace::changes::{Change, Content, Shown, Status};
    let (mut screen, mut app) = fullscreen(60, 20, &paragraphs(3));
    app.paste("/diff");
    let list = read_asked(&mut app, &mut screen);
    let read = |request, read| crate::testing::event(EventKind::Changes { request, read });
    let file = Change {
        path: "a.txt".to_owned(),
        status: Status::Changed,
        content: Content::Text {
            added: 1,
            removed: 0,
        },
    };
    app.apply(&read(list, ChangesRead::Listed(vec![file])));
    let opened = read_asked(&mut app, &mut screen);
    let in_file = Shown::Diff {
        text: "+in the file\n".to_owned(),
        cut: false,
    };
    app.apply(&read(opened, ChangesRead::Shown(in_file)));
    screen.draw(&mut app, *START).unwrap();
    let short = shown(&screen);
    assert_eq!(short[1], "+ in the file", "{short:#?}");
    assert!(
        !short.iter().any(|row| row.contains("Jump to bottom")),
        "a file that fits has nothing below: {short:#?}"
    );
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(7),
        call_id: "s".to_owned(),
        tool: "shell".to_owned(),
        args_display: String::new(),
    })));
    app.apply(&record(RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(7),
        display: "$ make deploy".to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    })));
    // A second after the last key.
    app.open_held(Instant::now() + Duration::from_secs(1));
    screen.draw(&mut app, *START).unwrap();
    let rows = shown(&screen);
    assert!(
        rows.iter().any(|row| row.contains("$ make deploy")),
        "{rows:#?}"
    );
    assert!(
        !rows.iter().any(|row| row.contains("+in the file")),
        "{rows:#?}"
    );
}

fn ctrl_f(app: &mut App, screen: &mut Screen<TestBackend>) {
    press(app, screen, KeyCode::Char('f'), KeyModifiers::CONTROL);
}

fn typing(app: &mut App, screen: &mut Screen<TestBackend>, text: &str) {
    for c in text.chars() {
        press(app, screen, KeyCode::Char(c), KeyModifiers::NONE);
    }
}

fn foot(screen: &Screen<TestBackend>) -> String {
    shown(screen)
        .into_iter()
        .find(|row| row.starts_with("Find:"))
        .unwrap_or_default()
}

#[test]
fn search_finds_words_across_a_wrap_moves_between_matches_and_esc_puts_the_view_back() {
    let text = format!(
        "{}{}retry backoff here\n\nstill stre",
        paragraphs(20).replace("\n\nstill stre", "\n\n"),
        "word ".repeat(7)
    );
    let (mut screen, mut app) = fullscreen(44, 14, &text);
    press(&mut app, &mut screen, KeyCode::PageUp, KeyModifiers::NONE);
    let place = shown(&screen);
    ctrl_f(&mut app, &mut screen);
    typing(&mut app, &mut screen, "RETRY BACKOFF");
    assert!(
        foot(&screen).starts_with("Find: RETRY BACKOFF · 1 of 1"),
        "{:#?}",
        shown(&screen)
    );
    for _ in 0..13 {
        press(
            &mut app,
            &mut screen,
            KeyCode::Backspace,
            KeyModifiers::NONE,
        );
    }
    typing(&mut app, &mut screen, "paragraph 1");
    assert!(foot(&screen).contains(" of 11"), "{:#?}", shown(&screen));
    let at = foot(&screen);
    press(&mut app, &mut screen, KeyCode::Up, KeyModifiers::NONE);
    assert_ne!(foot(&screen), at, "an older match");
    press(&mut app, &mut screen, KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(shown(&screen), place, "the view as it was");
    ctrl_f(&mut app, &mut screen);
    typing(&mut app, &mut screen, "paragraph 2");
    let kept = shown(&screen);
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(shown(&screen)[..9], kept[..9], "Enter keeps the place");
    assert_eq!(foot(&screen), "");
}

#[test]
fn search_shows_long_output_whole_and_esc_collapses_it_again() {
    let (mut screen, mut app) = fullscreen(60, 20, &paragraphs(1));
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "c".to_owned(),
        tool: "shell".to_owned(),
        args_display: String::new(),
    })));
    app.apply(&record(RecordBody::ToolOutcome(
        openclank_core::record::ToolOutcome {
            op: Seq(5),
            status: openclank_core::record::ToolStatus::Ok,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 1,
            result: "one\ntwo\nthree\nfour\nfive".into(),
            edit: None,
        },
    )));
    screen.draw(&mut app, *START).unwrap();
    let collapsed = "… +2 lines (ctrl+o to expand)".to_owned();
    assert!(shown(&screen).contains(&collapsed));
    ctrl_f(&mut app, &mut screen);
    typing(&mut app, &mut screen, "five");
    assert!(
        foot(&screen).starts_with("Find: five · 1 of 1"),
        "{:#?}",
        shown(&screen)
    );
    press(&mut app, &mut screen, KeyCode::Esc, KeyModifiers::NONE);
    assert!(shown(&screen).contains(&collapsed), "{:#?}", shown(&screen));
    ctrl_f(&mut app, &mut screen);
    typing(&mut app, &mut screen, "five");
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        !shown(&screen).contains(&collapsed),
        "kept whole after Enter"
    );
}

#[test]
fn new_output_adds_to_the_count_without_moving_the_match_and_keys_never_answer() {
    use openclank_core::record::ApprovalRequested;
    let (mut screen, mut app) = fullscreen(44, 14, &paragraphs(20));
    app.paste("/find paragraph 1");
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        foot(&screen).starts_with("Find: paragraph 1 · "),
        "{:#?}",
        shown(&screen)
    );
    let before = foot(&screen);
    let rows = shown(&screen);
    app.apply(&delta(1, "ll streaming, paragraph 1 again"));
    screen.draw(&mut app, *START).unwrap();
    let after = foot(&screen);
    assert_eq!(
        before.split(" of ").next(),
        after.split(" of ").next(),
        "{after}"
    );
    assert!(after.contains(" of 12"), "{after}");
    assert_eq!(shown(&screen)[..8], rows[..8], "the view stays");
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(7),
        call_id: "s".to_owned(),
        tool: "shell".to_owned(),
        args_display: String::new(),
    })));
    app.apply(&record(RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(7),
        display: "$ make".to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    })));
    screen.draw(&mut app, *START).unwrap();
    let key = TerminalEvent::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(input(&mut app, &mut screen, key, false), None);
    screen.draw(&mut app, *START).unwrap();
    assert!(
        foot(&screen).starts_with("Find: paragraph 1y"),
        "{:#?}",
        shown(&screen)
    );
}

#[test]
fn search_finds_in_an_open_thread() {
    let (mut screen, mut app) = fullscreen(44, 14, &paragraphs(3));
    let child = "019a6d0e-7c00-7000-8000-0000000000c1".parse().unwrap();
    agent(&mut app, child, "explorer-1", 40);
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('t'),
        KeyModifiers::CONTROL,
    );
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    ctrl_f(&mut app, &mut screen);
    typing(&mut app, &mut screen, "line 7");
    assert!(
        foot(&screen).starts_with("Find: line 7 · 1 of 1"),
        "{:#?}",
        shown(&screen)
    );
    assert!(
        shown(&screen)
            .iter()
            .any(|row| row.starts_with("explorer-1 line 7")),
        "{:#?}",
        shown(&screen)
    );
}

#[test]
fn search_fits_80_by_24_and_44_by_14() {
    for (width, height) in [(80, 24), (44, 14)] {
        let (mut screen, mut app) = fullscreen(width, height, &paragraphs(30));
        ctrl_f(&mut app, &mut screen);
        typing(&mut app, &mut screen, "paragraph 2");
        insta::assert_snapshot!(
            format!("search_{width}x{height}"),
            shown(&screen).join("\n")
        );
    }
}

#[test]
fn an_early_match_in_a_long_unfinished_paragraph_is_shown_and_held() {
    let paragraph = format!("MARK {}", "word ".repeat(400));
    let (mut screen, mut app) = fullscreen(44, 14, &format!("{}{paragraph}", paragraphs(3)));
    ctrl_f(&mut app, &mut screen);
    typing(&mut app, &mut screen, "mark");
    let rows = shown(&screen);
    assert!(
        rows.iter().any(|row| row.contains("MARK word")),
        "{rows:#?}"
    );
    app.apply(&delta(1, &"more ".repeat(100)));
    screen.draw(&mut app, *START).unwrap();
    assert_eq!(shown(&screen)[..10], rows[..10], "held on the match");
}

/// A conversation of the lines `from` to 12, each `line N`, with `hit` on
/// lines 3, 6, 9 and 12, wrapped to 40 columns.
fn numbered(from: usize) -> Vec<Vec<crate::screen::Fitted>> {
    let rows: Vec<crate::row::Row> = (from..=12)
        .map(|n| {
            let hit = if n % 3 == 0 { " hit" } else { "" };
            crate::row::Row::plain(&format!("line {n}{hit}"))
        })
        .collect();
    vec![crate::screen::fit_unit_joined(&rows, 40)]
}

fn view_rows(view: &mut crate::terminal::Conversation) -> Vec<String> {
    let mut terminal = ratatui::Terminal::new(TestBackend::new(40, 8)).unwrap();
    terminal
        .draw(|frame| view.draw(frame, frame.area(), &[]))
        .unwrap();
    rows(terminal.backend().buffer())
}

#[test]
fn output_dropped_from_the_front_keeps_the_match_or_moves_to_the_oldest_left() {
    let mut view = crate::terminal::Conversation::new(numbered(1), 40);
    view_rows(&mut view);
    view.find("hit".to_owned(), 0);
    let found = view_rows(&mut view);
    assert!(
        found.last().unwrap().starts_with("Find: hit · 4 of 4"),
        "{found:#?}"
    );
    assert!(
        found.iter().any(|row| row == "line 12 hit"),
        "the last row shows"
    );
    let mut kept_view = crate::terminal::Conversation::new(numbered(1), 40);
    view_rows(&mut kept_view);
    kept_view.find("hit".to_owned(), 0);
    view_rows(&mut kept_view);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    kept_view.key(enter, &[], false);
    let accepted = view_rows(&mut kept_view);
    assert!(
        accepted.iter().any(|row| row == "line 12 hit"),
        "{accepted:#?}"
    );
    view.first_line = 4;
    view.replace(numbered(5));
    let kept = view_rows(&mut view);
    assert!(
        kept.last().unwrap().starts_with("Find: hit · 3 of 3"),
        "{kept:#?}"
    );
    assert!(kept.iter().any(|row| row == "line 12 hit"), "{kept:#?}");
    let mut oldest = crate::terminal::Conversation::new(numbered(1), 40);
    view_rows(&mut oldest);
    oldest.find("hit".to_owned(), 0);
    view_rows(&mut oldest);
    for _ in 0..3 {
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        oldest.key(up, &[], false);
    }
    assert!(
        view_rows(&mut oldest)
            .last()
            .unwrap()
            .starts_with("Find: hit · 1 of 4")
    );
    oldest.first_line = 4;
    oldest.replace(numbered(5));
    let moved = view_rows(&mut oldest);
    assert!(
        moved.last().unwrap().starts_with("Find: hit · 1 of 3"),
        "{moved:#?}"
    );
}

#[test]
fn find_inside_collapsed_output_shows_its_match_in_the_frame_it_opens() {
    let (mut screen, mut app) = fullscreen(60, 20, &paragraphs(1));
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "c".to_owned(),
        tool: "shell".to_owned(),
        args_display: String::new(),
    })));
    app.apply(&record(RecordBody::ToolOutcome(
        openclank_core::record::ToolOutcome {
            op: Seq(5),
            status: openclank_core::record::ToolStatus::Ok,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 1,
            result: "one\ntwo\nthree\nfour\nfive".into(),
            edit: None,
        },
    )));
    screen.draw(&mut app, *START).unwrap();
    app.paste("/find five");
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    assert!(
        foot(&screen).starts_with("Find: five · 1 of 1"),
        "{:#?}",
        shown(&screen)
    );
    // Ctrl+O while searching leaves it whole; it applies once search ends.
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    );
    assert!(
        foot(&screen).starts_with("Find: five · 1 of 1"),
        "{:#?}",
        shown(&screen)
    );
    press(&mut app, &mut screen, KeyCode::Esc, KeyModifiers::NONE);
    assert!(
        !shown(&screen)
            .iter()
            .any(|row| row.contains("ctrl+o to expand")),
        "Ctrl+O set it whole"
    );
}

#[test]
fn a_threads_own_ctrl_o_setting_survives_a_search_and_enter_keeps_its_thread_whole() {
    use openclank_core::record::{ToolOutcome, ToolStatus};
    let (mut screen, mut app) = fullscreen(60, 20, &paragraphs(1));
    let child: openclank_core::record::SessionId =
        "019a6d0e-7c00-7000-8000-0000000000c1".parse().unwrap();
    agent(&mut app, child, "explorer-1", 2);
    app.apply(&in_session(
        child,
        RecordBody::ToolCall(ToolCall {
            op: Seq(5),
            call_id: "c".to_owned(),
            tool: "shell".to_owned(),
            args_display: String::new(),
        }),
    ));
    app.apply(&in_session(
        child,
        RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(5),
            status: ToolStatus::Ok,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 1,
            result: "one\ntwo\nthree\nfour\nfive".into(),
            edit: None,
        }),
    ));
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('t'),
        KeyModifiers::CONTROL,
    );
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    );
    let collapsed = |screen: &Screen<TestBackend>| {
        shown(screen)
            .iter()
            .any(|row| row.contains("ctrl+o to expand"))
    };
    assert!(!collapsed(&screen), "the thread set whole");
    ctrl_f(&mut app, &mut screen);
    press(&mut app, &mut screen, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!collapsed(&screen), "the thread's own setting stays");
    assert!(!app.expanded(), "the conversation's too");
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('o'),
        KeyModifiers::CONTROL,
    );
    assert!(collapsed(&screen));
    ctrl_f(&mut app, &mut screen);
    typing(&mut app, &mut screen, "five");
    press(&mut app, &mut screen, KeyCode::Enter, KeyModifiers::NONE);
    assert!(!collapsed(&screen), "Enter keeps the thread whole");
    assert!(!app.expanded(), "and leaves the conversation as it was");
}

/// A view of `lines`, each a row of its own, 40 columns wide.
fn lines_view(lines: &[&str]) -> Vec<Vec<crate::screen::Fitted>> {
    let rows: Vec<crate::row::Row> = lines
        .iter()
        .map(|line| crate::row::Row::plain(line))
        .collect();
    vec![crate::screen::fit_unit_joined(&rows, 40)]
}

#[test]
fn a_growing_last_line_leaves_the_match_on_where_it_is() {
    let mut view = crate::terminal::Conversation::new(
        lines_view(&["first hit", "second hit", "streaming wor"]),
        40,
    );
    view_rows(&mut view);
    view.find("hit".to_owned(), 0);
    view_rows(&mut view);
    view.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE), &[], false);
    assert!(
        view_rows(&mut view)
            .last()
            .unwrap()
            .starts_with("Find: hit · 1 of 2")
    );
    view.replace(lines_view(&[
        "first hit",
        "second hit",
        "streaming word hit",
    ]));
    let rows = view_rows(&mut view);
    assert!(
        rows.last().unwrap().starts_with("Find: hit · 1 of 3"),
        "{rows:#?}"
    );
}

#[test]
fn search_shows_no_count_until_something_is_typed() {
    let (mut screen, mut app) = fullscreen(60, 14, &paragraphs(3));
    ctrl_f(&mut app, &mut screen);
    assert_eq!(
        foot(&screen),
        "Find:  · ↑↓ match · Enter keep · Esc back",
        "{:#?}",
        shown(&screen)
    );
    typing(&mut app, &mut screen, "zz");
    assert!(
        foot(&screen).starts_with("Find: zz · 0 of 0"),
        "{}",
        foot(&screen)
    );
}

#[test]
fn one_blank_row_sets_the_conversation_off_from_the_rule_or_the_activity_line() {
    let (mut screen, mut app) = fullscreen(40, 9, &paragraphs(3));
    let rows = shown(&screen);
    let rule = rows.iter().position(|row| row.starts_with('─')).unwrap();
    assert_eq!(rows[rule - 2..rule], ["still stre", ""], "{rows:#?}");
    let conversation = rows[..=rule].to_vec();
    app.apply(&turn_started());
    screen.draw(&mut app, *START).unwrap();
    let rows = shown(&screen);
    assert_eq!(rows[..=rule], conversation, "a plain turn adds no row");
    app.apply(&crate::testing::todo(4, &[("one", "pending")]));
    screen.draw(&mut app, *START).unwrap();
    let rows = shown(&screen);
    let rule = rows.iter().position(|row| row.starts_with('─')).unwrap();
    assert!(rows[rule - 1].starts_with("● todo 0/1"), "{rows:#?}");
    assert_eq!(rows[rule - 3..rule - 1], ["still stre", ""], "{rows:#?}");
}

#[test]
fn at_a_phones_width_calls_start_at_the_edge_and_an_approval_still_answers() {
    use openclank_core::frontend::EventKind;
    use openclank_core::record::{Exit, ToolOutcome, ToolStatus};
    let (mut screen, mut app) = fullscreen(40, 24, "Checking.");
    let call = |op, tool: &str| {
        record(RecordBody::ToolCall(ToolCall {
            op: Seq(op),
            call_id: format!("c{op}"),
            tool: tool.to_owned(),
            args_display: String::new(),
        }))
    };
    app.apply(&call(4, "shell"));
    app.apply(&crate::testing::event(EventKind::Change {
        op: Seq(4),
        display: "$ ls".to_owned(),
    }));
    app.apply(&record(RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(4),
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: Some(Exit::Code(0)),
        duration_ms: 1,
        result: "Exit code 0.\na.rs".to_owned(),
        edit: None,
    })));
    app.apply(&call(5, "edit"));
    app.apply(&record(RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(5),
        display: "edit a.rs (+1 -0)\n@@ -1 +1,2 @@\n a\n+b".to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    })));
    screen.draw(&mut app, *START).unwrap();
    let rows = shown(&screen);
    let text = rows.join("\n");
    assert!(
        text.contains("$ ls\na.rs\n")
            && text.contains("● edit a.rs (+1 -0)\n@@ -1 +1,2 @@\n  a\n+ b"),
        "{text}"
    );
    assert!(!text.contains('└'), "{text}");
    for line in ["Make this change?", "❯ Yes (y)"] {
        assert!(text.contains(line), "{text}");
    }
    let yes = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    assert!(matches!(
        app.key(yes),
        Some(Command::Answer { op: Seq(5), .. })
    ));
}

/// A full-screen view `width` columns wide in the dark theme, after your
/// message `text`.
fn painted_message(width: u16, text: &str) -> (Screen<TestBackend>, App) {
    use openclank_core::record::{InputSource, InputState, UserInput};
    crate::theme::use_theme(crate::theme::Theme::Dark, crate::theme::Overrides::new());
    let (mut screen, mut app) = fullscreen(width, 16, "");
    app.apply(&record(RecordBody::UserInput(UserInput {
        text: text.to_owned(),
        source: InputSource::Tui,
        state: InputState::Immediate,
    })));
    screen.draw(&mut app, *START).unwrap();
    (screen, app)
}

#[test]
fn search_finds_words_across_the_wrap_of_a_painted_message() {
    let (mut screen, mut app) =
        painted_message(30, "alpha beta gamma delta epsilon zeta eta theta");
    ctrl_f(&mut app, &mut screen);
    typing(&mut app, &mut screen, "delta epsilon");
    assert!(
        foot(&screen).starts_with("Find: delta epsilon · 1 of 1"),
        "{:#?}",
        shown(&screen)
    );
}

#[test]
fn a_copied_painted_message_carries_no_trailing_blanks() {
    let (mut screen, mut app) = painted_message(30, "alpha beta gamma delta epsilon");
    let rows = shown(&screen);
    let first = u16::try_from(
        rows.iter()
            .position(|row| row.starts_with("❯ alpha"))
            .unwrap(),
    )
    .unwrap();
    drag(&mut app, &mut screen, (0, first - 1), (29, first + 2));
    assert_eq!(clipboard(), "\n❯ alpha beta gamma delta epsilon\n");
}

/// Ctrl and Alt together, as Windows reports `AltGr`.
const ALTGR: KeyModifiers = KeyModifiers::CONTROL.union(KeyModifiers::ALT);

fn altgr_typing(app: &mut App, screen: &mut Screen<TestBackend>, text: &str) {
    for c in text.chars() {
        press(app, screen, KeyCode::Char(c), ALTGR);
    }
}

#[test]
fn altgr_types_its_characters_in_the_prompt_the_history_search_and_find() {
    let (mut screen, mut app) = fullscreen(60, 14, &paragraphs(3));
    altgr_typing(&mut app, &mut screen, "@ą€");
    assert!(
        shown(&screen).iter().any(|row| row.ends_with("❯ @ą€")),
        "{:#?}",
        shown(&screen)
    );
    // Ctrl+Alt with a letter stays a shortcut.
    altgr_typing(&mut app, &mut screen, "c");
    assert!(
        !shown(&screen).iter().any(|row| row.contains("@ą€c")),
        "{:#?}",
        shown(&screen)
    );

    let (mut screen, mut app) = fullscreen(60, 14, &paragraphs(3));
    press(
        &mut app,
        &mut screen,
        KeyCode::Char('r'),
        KeyModifiers::CONTROL,
    );
    altgr_typing(&mut app, &mut screen, "@ą€");
    assert!(
        shown(&screen)
            .iter()
            .any(|row| row.starts_with("search: @ą€")),
        "{:#?}",
        shown(&screen)
    );

    let (mut screen, mut app) = fullscreen(60, 14, &paragraphs(3));
    ctrl_f(&mut app, &mut screen);
    altgr_typing(&mut app, &mut screen, "@ą€");
    assert!(
        foot(&screen).starts_with("Find: @ą€ · 0 of 0"),
        "{}",
        foot(&screen)
    );
}
