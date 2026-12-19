//! The lines a session starts with: the version and the folder alone, with
//! `--no-sandbox` told on the trust screen before them.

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
    terminal.trust();
    terminal.wait_for("· Small ·");
    terminal
}

#[test]
fn a_start_shows_the_version_alone_and_the_trust_screen_tells_of_no_sandbox() {
    let mut terminal = started("start-ask", &[]);
    terminal.wait_for(&format!("OpenClank v{}", env!("CARGO_PKG_VERSION")));
    let shown = terminal.shown();
    for gone in [
        "● model",
        "● project",
        "checked when",
        "/init",
        "--no-sandbox",
    ] {
        assert!(!shown.contains(gone), "{gone}: {shown}");
    }
    assert!(terminal.quit(), "the session ends cleanly");
    let mut terminal = started("start-full-auto", &["--mode", "full-auto", "--no-sandbox"]);
    let shown = terminal.shown();
    assert!(shown.contains("--no-sandbox"), "{shown}");
    assert!(shown.contains("full-auto (no sandbox)"), "{shown}");
    assert!(terminal.quit(), "the session ends cleanly");
}
