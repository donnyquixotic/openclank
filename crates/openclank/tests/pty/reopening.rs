//! The fullscreen view while one session ends and the next opens: it stays
//! up, and every way out of the wait returns to the main screen.

use super::*;

const LEFT: &str = "\x1b[?1049l";

/// Written as each session shows the fullscreen view, and by the trust
/// question.
const MOUSE_ON: &str = "\x1b[?1000h";

/// A session in the fullscreen view, trusted, whose one server takes a
/// second to fail; what was written before it isn't counted.
fn fullscreen(dir: &Path) -> (Terminal, usize) {
    let config = "model = \"echo/echo\"\n[mcp_servers.slow]\ncommand = \"sleep\"\nargs = [\"1\"]\n";
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let terminal = Terminal::bare(dir);
    terminal.trust();
    terminal.wait_for("? for help");
    let start = terminal.written().len();
    (terminal, start)
}

/// How often `sequence` was written from `start` on.
fn count(terminal: &Terminal, start: usize, sequence: &str) -> usize {
    terminal.written()[start..].matches(sequence).count()
}

fn wait_for_count(terminal: &Terminal, start: usize, sequence: &str, wanted: usize) {
    until(
        || count(terminal, start, sequence) == wanted,
        &format!("{sequence:?} {wanted} times"),
        || terminal.written()[start..].to_owned(),
    );
}

/// Ends the session shown with `command`, and waits until the next one is
/// starting, when alone the terminal reads lines.
fn reopening(terminal: &Terminal, command: &str) {
    terminal.submit(command);
    until(
        || terminal.cooked(),
        "the session to end",
        || terminal.shown(),
    );
}

#[test]
fn the_view_stays_up_until_the_next_session_shows_and_is_left_once_at_the_end() {
    let dir = scratch("view-kept");
    let (mut terminal, start) = fullscreen(&dir);
    reopening(&terminal, "/clear");
    wait_for_count(&terminal, start, MOUSE_ON, 1);
    reopening(&terminal, "/mcp add other -- sleep 1");
    wait_for_count(&terminal, start, MOUSE_ON, 2);
    assert_eq!(count(&terminal, start, LEFT), 0, "left between sessions");
    assert_eq!(count(&terminal, start, "\x1b[?1049h"), 0, "entered twice");
    // `Starting…`, whose `a` is already in place from `○ ask`.
    assert_eq!(terminal.shown().matches("ing…").count(), 2);
    assert!(terminal.quit(), "the session ends cleanly");
    assert_eq!(count(&terminal, start, LEFT), 1);
    assert!(terminal.cooked());
}

#[test]
fn ctrl_c_while_the_next_session_starts_ends_the_process_on_the_main_screen() {
    let dir = scratch("view-ctrl-c");
    let (mut terminal, start) = fullscreen(&dir);
    reopening(&terminal, "/clear");
    terminal.send(b"\x03");
    assert!(terminal.child.wait().unwrap().success());
    assert_eq!(count(&terminal, start, LEFT), 1);
    assert!(terminal.cooked());
}

#[test]
fn a_next_session_that_cannot_start_says_why_on_the_main_screen() {
    let dir = scratch("view-error");
    let (mut terminal, start) = fullscreen(&dir);
    fs::write(dir.join("config/config.toml"), "model = 1\n").unwrap();
    terminal.submit("/clear");
    assert!(!terminal.child.wait().unwrap().success());
    wait_for_count(&terminal, start, "openclank: ", 1);
    assert_eq!(count(&terminal, start, LEFT), 1);
    let written = terminal.written();
    assert!(written.rfind(LEFT) < written.rfind("openclank: "));
    assert!(terminal.cooked());
}

#[test]
fn setup_the_trust_question_and_scrollback_leave_the_view_once() {
    let dir = scratch("view-left");
    let (mut terminal, start) = fullscreen(&dir);
    terminal.submit("/setup");
    terminal.wait_for("Endpoints:");
    assert_eq!(count(&terminal, start, LEFT), 1, "setup asks outside it");
    terminal.send(b"\x1b");
    wait_for_count(&terminal, start, MOUSE_ON, 1);

    // Trusted no longer, the folder is asked about again.
    let start = terminal.written().len();
    fs::remove_file(dir.join("data/trusted-folders.json")).unwrap();
    terminal.submit("/clear");
    wait_for_count(&terminal, start, MOUSE_ON, 1);
    terminal.send(b"1");
    wait_for_count(&terminal, start, MOUSE_ON, 2);
    assert_eq!(count(&terminal, start, LEFT), 1, "the question left it");
    assert_eq!(count(&terminal, start, "\x1b[?1049h"), 1);

    let start = terminal.written().len();
    let config = format!("model = \"echo/echo\"\n{SCROLLBACK}");
    fs::write(dir.join("config/config.toml"), config).unwrap();
    terminal.submit("/clear");
    wait_for_count(&terminal, start, LEFT, 1);
    assert!(terminal.quit(), "the session ends cleanly");
    assert_eq!(count(&terminal, start, LEFT), 1);
}
