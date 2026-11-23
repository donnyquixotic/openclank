//! Keys the terminal sends as escape sequences reach the interface: Shift+Tab
//! switches the mode in turn and never into full-auto, and Esc twice clears
//! a draft into the history, where Up and Ctrl+R find it.

use super::*;
use crate::endpoint::{fixture_config, serve};

/// Each message the session in `dir` has recorded, in order.
fn sent(dir: &Path) -> Vec<Value> {
    records(dir)
        .into_iter()
        .filter(|record| record["type"] == "user_input")
        .map(|record| record["text"].clone())
        .collect()
}

/// A stream whose reply is `text`.
fn reply(text: &str) -> String {
    let chunk =
        json!({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": "stop"}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// Each mode the session in `dir` has recorded switching to, in order.
fn modes(dir: &Path) -> Vec<Value> {
    records(dir)
        .into_iter()
        .filter(|record| record["type"] == "mode")
        .map(|record| record["mode"].clone())
        .collect()
}

#[test]
fn shift_tab_switches_the_mode_in_turn_and_never_into_full_auto() {
    let dir = scratch("shift-tab");
    let (port, _server) = serve(Vec::<String>::new());
    fs::write(dir.join("config/config.toml"), fixture_config(port)).unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--mode", "full-auto", "--no-sandbox"]);
    terminal.wait_for("Trust this folder? [y/N]");
    terminal.answer("y");
    terminal.wait_for("· Small ·");
    let started = modes(&dir).len();
    // The status line redraws only the cells that change: after ask,
    // auto-edit's `a` stays, and after auto-edit, read-only's `-` does.
    for drawn in ["ask", "uto-edit", "read", "ask"] {
        let before = terminal.shown().len();
        // Shift+Tab.
        terminal.send(b"\x1b[Z");
        until(
            || terminal.shown()[before..].contains(drawn),
            &format!("the status line to show {drawn}"),
            || terminal.shown(),
        );
    }
    until(
        || modes(&dir).len() == started + 4,
        "the four switches to be recorded",
        || format!("{:?}", modes(&dir)),
    );
    assert_eq!(
        modes(&dir)[started..],
        [
            json!("ask"),
            json!("auto-edit"),
            json!("read-only"),
            json!("ask")
        ]
    );
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn esc_twice_clears_a_draft_that_up_and_ctrl_r_bring_back() {
    let dir = scratch("history-keys");
    let (port, _server) = serve(vec![reply("One."), reply("Two.")]);
    fs::write(dir.join("config/config.toml"), fixture_config(port)).unwrap();
    let mut terminal = Terminal::arguments(&dir, &[]);
    terminal.wait_for("Trust this folder? [y/N]");
    terminal.answer("y");
    terminal.wait_for("· Small ·");
    terminal.send(b"a draft");
    // Two presses, as a person makes them, so the terminal sends each Esc
    // on its own.
    for _ in 0..2 {
        thread::sleep(Duration::from_millis(150));
        terminal.send(b"\x1b");
    }
    thread::sleep(Duration::from_millis(150));
    // Enter on the cleared input sends nothing; Up brings the draft back.
    terminal.send(b"\r");
    terminal.send(b"\x1b[A");
    terminal.send(b"\r");
    terminal.wait_for("One.");
    // Ctrl+R, a query, Enter to take the match, Enter to send it.
    terminal.send(b"\x12dra");
    terminal.send(b"\r");
    terminal.send(b"\r");
    terminal.wait_for("Two.");
    assert_eq!(sent(&dir), [json!("a draft"), json!("a draft")]);
    assert!(terminal.quit(), "the session ends cleanly");
}
