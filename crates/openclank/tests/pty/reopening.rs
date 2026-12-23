//! The fullscreen view while one session ends and the next opens: it stays
//! up, and is left once when the process ends meanwhile, by Ctrl+C, a
//! hang-up signal or a session that can't start.

use std::os::unix::fs::PermissionsExt;

use super::*;

const LEFT: &str = "\x1b[?1049l";

/// Written as each session shows the fullscreen view, and by the trust
/// question.
const MOUSE_ON: &str = "\x1b[?1000h";

/// A session in the fullscreen view, trusted, whose one server notes its
/// start in `starts` and takes a second to fail; what was written before it
/// isn't counted.
fn fullscreen(dir: &Path) -> (Terminal, usize) {
    let started = format!("echo >> '{}'; exec sleep 1", dir.join("starts").display());
    let config = format!(
        "model = \"echo/echo\"\n[mcp_servers.slow]\ncommand = \"sh\"\nargs = [\"-c\", {started:?}]\n"
    );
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

/// Waits for the process to end and for everything it wrote to be read, and
/// says whether it ended in success.
fn ended(terminal: &mut Terminal) -> bool {
    let status = terminal.child.wait().unwrap();
    let reader = terminal.reader.take().unwrap();
    until(
        || reader.is_finished(),
        "the output to end",
        || terminal.shown(),
    );
    status.success()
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
    assert!(terminal.quit() && ended(&mut terminal), "it ends cleanly");
    assert_eq!(count(&terminal, start, LEFT), 1);
    assert!(terminal.cooked());
}

#[test]
fn what_a_start_leaves_out_shows_in_the_next_session_and_not_over_the_view() {
    let dir = scratch("view-left-out");
    let skill = dir.join("config/skills/broken");
    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "no front matter\n").unwrap();
    let (mut terminal, start) = fullscreen(&dir);
    reopening(&terminal, "/clear");
    wait_for_count(&terminal, start, MOUSE_ON, 1);
    // Drawn, the words come without some of the spaces between them.
    let wait_for_words = |words: &str| {
        until(
            || terminal.shown().replace(' ', "").contains(words),
            words,
            || terminal.shown(),
        );
    };
    wait_for_words("isleftout:SKILL.mdstartswithnofrontmatter");
    assert_eq!(count(&terminal, start, "openclank: "), 0);
    // The server that failed at both starts is only in `/mcp`.
    assert!(!terminal.written().contains("`slow`"));
    terminal.submit("/mcp");
    wait_for_words("slowdidn'tstart:theserverexited");

    // With no next session, it is on the main screen above why.
    let sessions = dir.join("data/sessions");
    fs::set_permissions(&sessions, fs::Permissions::from_mode(0o500)).unwrap();
    terminal.submit("/clear");
    let started = ended(&mut terminal);
    fs::set_permissions(&sessions, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!started);
    assert_eq!(count(&terminal, start, "openclank: "), 2);
    let written = terminal.written();
    let (_, after) = written.rsplit_once(LEFT).unwrap();
    assert!(
        after.contains("is left out: SKILL.md starts with no frontmatter\r\nopenclank: "),
        "{after}"
    );
}

#[test]
fn a_hang_up_while_the_next_sessions_server_starts_leaves_the_view() {
    let dir = scratch("view-hang-up");
    let (mut terminal, start) = fullscreen(&dir);
    terminal.submit("/clear");
    let starts = || fs::read(dir.join("starts")).unwrap().len();
    until(
        || starts() == 2,
        "the next session's server to start",
        || terminal.shown(),
    );
    let pid = terminal.child.process_id().unwrap().to_string();
    let sent = std::process::Command::new("kill")
        .args(["-HUP", &pid])
        .status()
        .unwrap();
    assert!(sent.success());
    assert!(ended(&mut terminal));
    assert_eq!(count(&terminal, start, LEFT), 1);
}

#[test]
fn ctrl_c_while_the_next_session_starts_ends_the_process_on_the_main_screen() {
    let dir = scratch("view-ctrl-c");
    let (mut terminal, start) = fullscreen(&dir);
    reopening(&terminal, "/clear");
    terminal.send(b"\x03");
    assert!(ended(&mut terminal));
    assert_eq!(count(&terminal, start, LEFT), 1);
    assert!(terminal.cooked());
}

#[test]
fn a_next_session_that_cannot_start_says_why_on_the_main_screen() {
    let dir = scratch("view-error");
    let (mut terminal, start) = fullscreen(&dir);
    fs::write(dir.join("config/config.toml"), "model = 1\n").unwrap();
    terminal.submit("/clear");
    assert!(!ended(&mut terminal));
    assert_eq!(count(&terminal, start, "openclank: "), 1);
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
    assert!(terminal.quit() && ended(&mut terminal), "it ends cleanly");
    assert_eq!(count(&terminal, start, LEFT), 1);
}
