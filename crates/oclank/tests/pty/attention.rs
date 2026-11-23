//! What reaches you outside the viewport: the tab title follows the
//! session's state and is cleared on quit, and after the terminal reports
//! losing focus, a question and a turn's end each ring the bell once.

use super::*;
use crate::endpoint::{fixture_config, serve};

/// A stream whose reply is `text`.
fn reply(text: &str) -> String {
    let chunk =
        json!({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": "stop"}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// A stream that asks to write `notes.md`, which in ask mode asks you.
fn write_call() -> String {
    let arguments = json!({ "path": "notes.md", "content": "x\n" }).to_string();
    let call = json!({"choices": [{
        "index": 0,
        "delta": {"tool_calls": [{
            "index": 0,
            "id": "call-1",
            "type": "function",
            "function": {"name": "write", "arguments": arguments},
        }]},
        "finish_reason": "tool_calls",
    }]});
    format!("data: {call}\n\ndata: [DONE]\n\n")
}

/// The tab titles in `written`, in order.
fn titles(written: &str) -> Vec<&str> {
    written
        .split("\x1b]0;")
        .skip(1)
        .filter_map(|title| title.split_once('\x07').map(|(title, _)| title))
        .collect()
}

/// The bells rung in `written`: each one that ends no title.
fn bells(written: &str) -> usize {
    written.matches('\x07').count() - titles(written).len()
}

#[test]
fn the_title_follows_the_state_and_the_bell_rings_only_after_focus_is_lost() {
    let dir = scratch("attention");
    let replies = vec![reply("One."), write_call(), reply("Done.")];
    let (port, _server) = serve(replies);
    fs::write(dir.join("config/config.toml"), fixture_config(port)).unwrap();
    let mut terminal = Terminal::arguments(&dir, &[]);
    terminal.wait_for("Trust this folder? [y/N]");
    terminal.answer("y");
    terminal.wait_for("· Small ·");
    assert!(
        terminal.written().contains("\x1b[?1004h"),
        "focus reports are on"
    );
    terminal.submit("first");
    terminal.wait_for("One.");
    assert_eq!(bells(&terminal.written()), 0, "focused: no bell");
    // The terminal reports losing focus.
    terminal.send(b"\x1b[O");
    thread::sleep(Duration::from_millis(150));
    terminal.submit("second");
    terminal.wait_for("needs you");
    until(
        || bells(&terminal.written()) == 1,
        "a bell for the question",
        || format!("{:?}", terminal.written()),
    );
    assert!(
        titles(&terminal.written()).contains(&"● needs you · work"),
        "{:?}",
        titles(&terminal.written())
    );
    terminal.send(b"n");
    terminal.wait_for("Done.");
    until(
        || bells(&terminal.written()) == 2,
        "a bell for the turn's end",
        || format!("{:?}", terminal.written()),
    );
    assert_eq!(titles(&terminal.written()).last(), Some(&"○ work"));
    assert!(terminal.quit(), "the session ends cleanly");
    let written = terminal.written();
    assert_eq!(titles(&written).last(), Some(&""), "cleared on quit");
    assert!(written.contains("\x1b[?1004l"), "focus reports are off");
}
