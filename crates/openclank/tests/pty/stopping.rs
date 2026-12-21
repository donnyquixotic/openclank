//! A signal, another terminal taking the session over, or the terminal
//! hanging up ends the interactive session as quitting does: what it
//! started stops, and the stop is recorded.

use portable_pty::ExitStatus;
use rustix::process::{Pid, Signal, kill_process};

use super::*;
use crate::endpoint::{
    assert_ends_within_a_second, fixture_config, long_command, serve, shell_call, started_group,
    stubborn_server,
};

/// The interactive session in auto mode, its model asking for a command
/// that runs for five minutes, and the command's process group once it has
/// started.
fn running_a_long_command(name: &str) -> (PathBuf, Terminal, Pid) {
    let dir = scratch(name);
    let group = dir.join("group");
    let (port, _server) = serve(vec![shell_call(&long_command(&group))]);
    fs::write(dir.join("config/config.toml"), fixture_config(port)).unwrap();
    let terminal = Terminal::arguments(&dir, &["--mode", "auto", "--no-sandbox"]);
    terminal.trust();
    terminal.wait_for("· Small ·");
    terminal.submit("Wait.");
    let group = started_group(&group);
    (dir, terminal, group)
}

/// Waits for the session to end, and asserts its records show the command
/// stopped, the turn cancelled and a clean shutdown last.
fn assert_stopped_and_recorded(dir: &Path, terminal: &mut Terminal) {
    let deadline = Instant::now() + PATIENCE;
    while terminal.child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "the session did not end: {}",
            terminal.shown()
        );
        thread::sleep(Duration::from_millis(20));
    }
    let records = records(dir);
    assert!(
        has(&records, "tool_outcome", "status", &json!("cancelled")),
        "{records:#?}"
    );
    assert!(
        has(&records, "turn_finished", "reason", &json!("cancelled")),
        "{records:#?}"
    );
    assert_eq!(records.last().unwrap()["type"], "shutdown", "{records:#?}");
}

fn process(terminal: &Terminal) -> Pid {
    let id = terminal.child.process_id().unwrap();
    Pid::from_raw(i32::try_from(id).unwrap()).unwrap()
}

#[test]
fn sigterm_stops_the_running_command_and_restores_the_terminal() {
    let (dir, mut terminal, group) = running_a_long_command("sigterm");
    let before = terminal.output.lock().unwrap().len();
    kill_process(process(&terminal), Signal::TERM).unwrap();
    assert_ends_within_a_second(group);
    assert_stopped_and_recorded(&dir, &mut terminal);
    let after = terminal.output.lock().unwrap()[before..].to_vec();
    // Leaving paste mode and focus reports, clearing the title and showing
    // the cursor is what a quit writes last.
    let restore = b"\x1b[?2004l\x1b[?1004l\x1b]0;\x07\x1b[?25h";
    assert!(
        after.windows(restore.len()).any(|window| window == restore),
        "{}",
        String::from_utf8_lossy(&after)
    );
    assert!(terminal.cooked(), "the terminal is back in its line mode");
}

#[test]
fn a_closed_terminal_stops_the_running_command_and_the_stop_is_recorded() {
    let (dir, mut terminal, group) = running_a_long_command("sighup");
    terminal.hang_up();
    assert_ends_within_a_second(group);
    assert_stopped_and_recorded(&dir, &mut terminal);
}

#[test]
fn a_session_taken_over_mid_turn_stops_the_running_command_as_quitting_does() {
    let (dir, mut terminal, group) = running_a_long_command("takeover");
    let claimant = Terminal::arguments(&dir, &["--continue"]);
    let deadline = Instant::now() + PATIENCE;
    while terminal.child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "the session did not end: {}",
            terminal.shown()
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert_ends_within_a_second(group);
    let shown = terminal.shown();
    assert!(
        shown.contains("This session moved to another terminal."),
        "{shown}"
    );
    let records = records(&dir);
    for (kind, field, value) in [
        ("tool_outcome", "status", "cancelled"),
        ("turn_finished", "reason", "cancelled"),
        ("shutdown", "reason", "quit"),
    ] {
        assert!(has(&records, kind, field, &json!(value)), "{records:#?}");
    }
    claimant.wait_for("Wait.");
    assert!(
        !claimant.shown().contains("a copy"),
        "the holder didn't let go within three seconds, so this opened a copy: {}",
        claimant.shown()
    );
}

/// The echo's session on the terminal `open` starts, trusted and showing,
/// with an MCP server that outlives its input, and the server's process
/// group once it has started.
fn with_a_stubborn_server(name: &str, open: fn(&Path) -> Terminal) -> (PathBuf, Terminal, Pid) {
    let dir = scratch(name);
    let pid = dir.join("server.pid");
    let config = format!("model = \"echo/echo\"\n{}", stubborn_server(&dir, &pid));
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let terminal = open(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · echo");
    let server = started_group(&pid);
    (dir, terminal, server)
}

/// How the process ended, once it has, within five seconds.
fn ended_promptly(terminal: &mut Terminal) -> ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = terminal.child.try_wait().unwrap() {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "the session did not end: {}",
            terminal.shown()
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn sigint_ends_the_session_as_sigterm_does_and_stops_its_servers() {
    let (dir, mut terminal, server) = with_a_stubborn_server("sigint", Terminal::bare);
    kill_process(process(&terminal), Signal::INT).unwrap();
    assert!(ended_promptly(&mut terminal).success());
    assert_ends_within_a_second(server);
    assert!(has(&records(&dir), "shutdown", "reason", &json!("quit")));
    assert!(terminal.cooked(), "the terminal is back in its line mode");
}

#[test]
fn ctrl_c_while_a_server_starts_ends_the_session_at_once_and_stops_the_server() {
    let dir = scratch("quit-at-start");
    let pid = dir.join("server.pid");
    // A server that never answers holds the start open for its ten seconds.
    let config = format!(
        "model = \"echo/echo\"\n[mcp_servers.silent]\ncommand = \"sh\"\nargs = [\"-c\", \"echo $$ > '{}'; exec sleep 60\"]\n",
        pid.display()
    );
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    let server = started_group(&pid);
    terminal.send(b"\x03");
    let deadline = Instant::now() + Duration::from_secs(1);
    while terminal.child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "the session did not end: {}",
            terminal.shown()
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert_ends_within_a_second(server);
    assert!(has(&records(&dir), "shutdown", "reason", &json!("quit")));
}

#[test]
fn closing_a_terminal_that_sends_no_sighup_ends_the_session_and_stops_its_servers() {
    let (dir, mut terminal, server) =
        with_a_stubborn_server("uncontrolled", Terminal::uncontrolled);
    terminal.hang_up();
    assert!(ended_promptly(&mut terminal).success());
    assert_ends_within_a_second(server);
    assert!(has(&records(&dir), "shutdown", "reason", &json!("quit")));
}

#[test]
fn closing_a_terminal_that_sends_no_sighup_at_the_trust_question_ends_the_process() {
    let dir = scratch("uncontrolled-trust");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::uncontrolled(&dir);
    terminal.wait_for("Trust");
    terminal.hang_up();
    assert!(!ended_promptly(&mut terminal).success());
    assert_eq!(records(&dir), Vec::<Value>::new());
}

#[test]
fn a_closed_terminal_leaves_no_empty_git_behind_auto_in_a_plain_folder() {
    let dir = scratch("hang-up-git");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--mode", "auto"]);
    terminal.trust();
    terminal.wait_for("· echo");
    let git = dir.join("work/.git");
    assert!(git.is_dir(), "auto made no empty .git");
    terminal.hang_up();
    ended_promptly(&mut terminal);
    assert!(fs::symlink_metadata(&git).is_err(), "the empty .git stayed");
}
