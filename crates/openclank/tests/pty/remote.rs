//! `--remote` with a relay on this computer, for a tunnel in front of it:
//! the session starts `openclank relay --local`, joins its room and says so
//! on the status line, and `/remote`'s panel turns it off, which stops the
//! relay.

use std::io::{BufRead as _, BufReader};
use std::net::{TcpListener, TcpStream};

use base64::Engine as _;

use super::*;
use crate::endpoint::{fixture_config, serve};

/// The computer's room, in hex, from the private file the session keeps it
/// in with the keychain off: after the two keys, its last 16 bytes.
fn room(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join("config/keys/remote.computer")).ok()?;
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(text.trim())
        .ok()?;
    let room = bytes.get(64..)?.iter().map(|byte| format!("{byte:02x}"));
    Some(room.collect::<Vec<_>>().concat())
}

/// Whether the relay on `port` lets a page join `room`, which it does only
/// while a session holds the room.
fn held(port: u16, room: &str) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let request = format!(
        "GET /page?room={room} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    );
    let mut status = String::new();
    stream.write_all(request.as_bytes()).is_ok()
        && BufReader::new(stream).read_line(&mut status).is_ok()
        && status.starts_with("HTTP/1.1 101")
}

#[test]
fn remote_at_the_start_runs_a_relay_here_joins_it_and_its_panel_turns_both_off() {
    let dir = scratch("remote");
    let (port, _server) = serve(Vec::<String>::new());
    let relay = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = format!(
        "{}\n[remote]\naddress = \"https://tunnel.example.net\"\nrelay = \"local\"\nport = {relay}\n",
        fixture_config(port)
    );
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--remote"]);
    terminal.trust();
    terminal.wait_for("· Small ·");
    let serving = || TcpStream::connect(("127.0.0.1", relay)).is_ok();
    until(
        serving,
        "the relay on this computer to serve its port",
        || terminal.shown(),
    );
    let config = fs::read_to_string(dir.join("config/config.toml")).unwrap();
    assert!(config.contains("secrets = \"file\""), "{config}");
    // A join the relay refuses counts toward its bound on failures, so the
    // room is asked for only a few times, a second apart.
    let room = room(&dir).unwrap();
    let joined = (0..5).any(|_| {
        thread::sleep(Duration::from_secs(1));
        held(relay, &room)
    });
    assert!(joined, "the session joined its room at the relay");
    // Turned on, remote shows its QR code and its panel.
    terminal.wait_for("Turn off");
    terminal.send(b"\r");
    until(|| !serving(), "the relay to stop", || terminal.shown());
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn remote_turned_on_in_a_second_session_takes_the_relay_and_the_room_over() {
    let dir = scratch("remote-takeover");
    let (port, _server) = serve(Vec::<String>::new());
    let relay = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = format!(
        "{}\n[remote]\naddress = \"https://tunnel.example.net\"\nrelay = \"local\"\nport = {relay}\n",
        fixture_config(port)
    );
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let mut first = Terminal::arguments(&dir, &["--remote"]);
    first.trust();
    first.wait_for("· Small ·");
    let serving = || TcpStream::connect(("127.0.0.1", relay)).is_ok();
    until(serving, "the first session's relay to serve", || {
        first.shown()
    });
    // The folder is trusted now, so the second session asks nothing.
    let mut second = Terminal::arguments(&dir, &["--remote"]);
    second.wait_for("· Small ·");
    // "Remote: can't reach the relay" becomes "Remote moved to another
    // session", and only the cells that change are written.
    first.wait_for("moved to");
    // The first session's relay stops and the second's takes the port; the
    // room is the second session's there.
    let room = room(&dir).unwrap();
    let joined = (0..8).any(|_| {
        thread::sleep(Duration::from_secs(1));
        held(relay, &room)
    });
    assert!(joined, "the second session holds the room at its relay");
    assert!(second.quit(), "the second session ends cleanly");
    assert!(first.quit(), "the first session ends cleanly");
}

/// A stream whose reply is `text`.
fn reply(text: &str) -> String {
    let chunk = serde_json::json!({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": "stop"}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

#[test]
fn a_relays_secret_pasted_into_remote_is_never_recorded_and_is_masked_in_later_sessions() {
    let dir = scratch("remote-secret");
    let secret = "5e".repeat(32);
    let (port, _server) = serve(vec![reply("First."), reply("Second.")]);
    fs::write(dir.join("config/config.toml"), fixture_config(port)).unwrap();
    // A relay here refuses the connection, so nothing leaves this computer.
    let mut terminal = Terminal::arguments(&dir, &[]);
    terminal.trust();
    terminal.wait_for("· Small ·");
    terminal.submit(&format!("/remote https://127.0.0.1:9 {secret}"));
    terminal.wait_for("Turn off");
    terminal.send(b"\x1b");
    terminal.submit("Hello.");
    terminal.wait_for("First.");
    assert!(terminal.quit(), "the first session ends cleanly");
    let first = serde_json::to_string(&records(&dir)).unwrap();
    assert!(!first.contains(&secret), "the line isn't recorded: {first}");

    // The next session knows the kept secret and masks it, as a key.
    let mut terminal = Terminal::arguments(&dir, &[]);
    terminal.wait_for("· Small ·");
    terminal.submit(&format!("The relay's secret is {secret}."));
    terminal.wait_for("Second.");
    assert!(terminal.quit(), "the second session ends cleanly");
    let both = serde_json::to_string(&records(&dir)).unwrap();
    assert!(!both.contains(&secret), "{both}");
    assert!(both.contains("[REDACTED:credential]"), "{both}");
}

#[test]
fn a_hang_up_sent_to_the_session_alone_stops_the_relay_it_runs() {
    use rustix::process::{Pid, Signal, kill_process};

    let dir = scratch("remote-hang-up");
    let (port, _server) = serve(Vec::<String>::new());
    let relay = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = format!(
        "{}\n[remote]\naddress = \"https://tunnel.example.net\"\nrelay = \"local\"\nport = {relay}\n",
        fixture_config(port)
    );
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let mut terminal = Terminal::under_a_shell(&dir, &["--remote"]);
    terminal.trust();
    terminal.wait_for("· Small ·");
    let serving = || TcpStream::connect(("127.0.0.1", relay)).is_ok();
    until(serving, "the relay to serve", || terminal.shown());
    // The session is the shell's one child.
    let shell = terminal.child.process_id().unwrap().to_string();
    let children = std::process::Command::new("pgrep")
        .args(["-P", &shell])
        .output()
        .unwrap();
    let session: i32 = String::from_utf8(children.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let session = Pid::from_raw(session).unwrap();
    kill_process(session, Signal::HUP).unwrap();
    until(
        || !serving(),
        "the relay to stop with the session",
        || terminal.shown(),
    );
    // The shell would stay a minute more, holding the terminal.
    let shell = Pid::from_raw(shell.parse().unwrap()).unwrap();
    kill_process(shell, Signal::KILL).unwrap();
    terminal.hang_up();
}
