//! Keys the terminal sends as escape sequences reach the interface: Shift+Tab
//! switches the mode in turn and never into full-auto.

use super::*;
use crate::endpoint::{fixture_config, serve};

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
