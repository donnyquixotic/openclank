//! `/doctor` inside a session: its report always ends, whatever a check
//! waits on.

use std::fs;
use std::net::TcpListener;
#[cfg(target_os = "linux")]
use std::os::unix::fs::PermissionsExt;

use super::{SCROLLBACK, Terminal, scratch};

/// A configuration whose model is on a server at `base_url`.
fn on_server(base_url: &str) -> String {
    format!(
        "model = \"local/qwen\"\n{SCROLLBACK}[endpoints.local]\nprotocol = \"openai_compatible\"\nbase_url = \"{base_url}\"\n"
    )
}

#[test]
fn doctor_reports_a_session_whose_server_is_gone() {
    let dir = scratch("doctor-refused");
    // A port nothing listens on once the listener is dropped.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = on_server(&format!("http://127.0.0.1:{port}/v1"));
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · qwen");
    terminal.submit("/doctor");
    terminal.wait_for("fail  endpoint local       nothing is listening");
    terminal.wait_for("ok    commands");
    terminal.wait_for("2 failed: model, endpoint local");
    assert!(terminal.quit(), "the session ends cleanly");
}

/// A check that never returns, here the sandbox's, whose `bwrap` hangs:
/// the report gives up at its deadline and says so.
#[cfg(target_os = "linux")]
#[test]
fn doctor_ends_at_its_deadline_when_a_check_never_returns() {
    let dir = scratch("doctor-hung");
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    let bwrap = bin.join("bwrap");
    fs::write(&bwrap, "#!/bin/sh\nexec sleep 60\n").unwrap();
    fs::set_permissions(&bwrap, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        dir.join("config/config.toml"),
        format!("model = \"echo/echo\"\n{SCROLLBACK}"),
    )
    .unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    // The question whether to trust the folder asks the sandbox too.
    let work = fs::canonicalize(dir.join("work")).unwrap();
    let trusted = serde_json::to_string(&[work]).unwrap();
    fs::write(dir.join("data/trusted-folders.json"), trusted).unwrap();
    let mut terminal = Terminal::with_path(&dir, &path);
    terminal.wait_for("○ ask · echo");
    terminal.submit("/doctor");
    terminal.wait_for("Checking.");
    terminal.wait_for("Doctor didn't finish in 20 s.");
    assert!(terminal.quit(), "the session ends cleanly");
}
