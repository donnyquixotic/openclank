//! The lines a session starts with: an ordinary start leaves the sandbox
//! unchecked, and a full-auto start without it says so.

use super::*;
use crate::endpoint::{fixture_config, serve};

/// The start lines of a session in `dir` started with `args`, once the
/// status line is drawn.
fn started(name: &str, args: &[&str]) -> Terminal {
    let dir = scratch(name);
    let (port, _server) = serve(Vec::<String>::new());
    fs::write(
        dir.join("config/config.toml"),
        format!("{SCROLLBACK}{}", fixture_config(port)),
    )
    .unwrap();
    fs::write(dir.join("work/AGENTS.md"), "Run the tests.\n").unwrap();
    let terminal = Terminal::arguments(&dir, args);
    terminal.wait_for("Trust this folder? [y/N]");
    terminal.answer("y");
    terminal.wait_for("· Small ·");
    terminal
}

#[test]
fn an_ordinary_start_leaves_the_sandbox_unchecked_and_a_full_auto_one_without_it_says_so() {
    let mut terminal = started("start-ask", &[]);
    let version = format!("oclank {}", env!("CARGO_PKG_VERSION"));
    for shown in [
        version.as_str(),
        "AGENTS.md",
        "not checked",
        "oclank doctor checks it",
    ] {
        terminal.wait_for(shown);
    }
    assert!(terminal.quit(), "the session ends cleanly");
    let mut terminal = started("start-full-auto", &["--mode", "full-auto", "--no-sandbox"]);
    terminal.wait_for("sandbox");
    let shown = terminal.shown();
    assert!(!shown.contains("not checked"), "{shown}");
    assert!(shown.contains("no sandbox"), "{shown}");
    assert!(terminal.quit(), "the session ends cleanly");
}
