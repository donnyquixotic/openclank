//! `--remote` with a relay on this computer, for a tunnel in front of it:
//! the session starts `openclank relay --local`, joins its room and says so
//! on the status line, a phone pairs over `/remote`'s panel, and the panel
//! turns remote off, which stops the relay.

use std::io::{BufRead as _, BufReader};
use std::net::{TcpListener, TcpStream};

use base64::Engine as _;
use openclank_noise::{Event, Link};
use openclank_page::phone::{Heard, Phone};
use tokio_tungstenite::tungstenite::{self, Message};

use super::*;
use crate::endpoint::{fixture_config, serve};

/// The tunnel's address, where nothing listens, so the session's check of
/// the page it opens stays on this computer, and fails.
const PAGE: &str = "https://127.0.0.1:9";

/// How a pairing link starts.
const LINK: &str = "127.0.0.1:9/#";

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
        "{}\n[remote]\naddress = \"{PAGE}\"\nrelay = \"local\"\nport = {relay}\n",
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
    // Turned on, remote shows its QR code, says the page can't be opened
    // from here, and `/remote` again opens its panel.
    terminal.wait_for("camera");
    until(
        || {
            terminal
                .shown()
                .replace(' ', "")
                .contains("startyourtunnel")
        },
        "the page to be said unreached",
        || terminal.shown(),
    );
    terminal.submit("/remote");
    terminal.wait_for("Turn off");
    terminal.send(b"\x1b[B\r");
    until(|| !serving(), "the relay to stop", || terminal.shown());
    assert!(terminal.quit(), "the session ends cleanly");
}

/// The fragment of the last pairing link written to `shown`, scrollback's
/// lines joined again: the room, the key and the secret, 110 characters.
fn last_fragment(shown: &str) -> Option<String> {
    let (_, after) = shown.rsplit_once(LINK)?;
    let fragment: String = after
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n'))
        .take(110)
        .collect();
    (fragment.len() == 110).then_some(fragment)
}

#[test]
fn a_phone_pairing_while_the_panel_is_open_is_asked_about_and_pairs_once_chosen() {
    let dir = scratch("remote-pair");
    let (port, _server) = serve(Vec::<String>::new());
    let relay = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = format!(
        "{SCROLLBACK}{}\n[remote]\naddress = \"{PAGE}\"\nrelay = \"local\"\nport = {relay}\n",
        fixture_config(port)
    );
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--remote"]);
    terminal.trust();
    terminal.wait_for("· Small ·");
    let serving = || TcpStream::connect(("127.0.0.1", relay)).is_ok();
    until(serving, "the relay to serve", || terminal.shown());
    let room = room(&dir).unwrap();
    let joined = (0..5).any(|_| {
        thread::sleep(Duration::from_secs(1));
        held(relay, &room)
    });
    assert!(joined, "the session joined its room at the relay");
    // Cells the screen already showed are skipped over, so words may come
    // without the spaces between them.
    let shows = |text: &str| {
        let text = text.replace(' ', "");
        until(
            || terminal.shown().replace(' ', "").contains(&text),
            &format!("the output to show {text:?}"),
            || terminal.shown(),
        );
    };
    let codes = || terminal.shown().matches(LINK).count();
    let before = codes();
    terminal.submit("/remote");
    shows("Turn off");
    until(|| codes() > before, "a new code", || terminal.shown());
    let link = Link::from_fragment(&last_fragment(&terminal.shown()).unwrap()).unwrap();

    // The phone's page pairs with the panel's code.
    let stream = TcpStream::connect(("127.0.0.1", relay)).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    let address = format!("ws://127.0.0.1:{relay}/page?room={room}");
    let (mut page, _) = tungstenite::client(address.as_str(), stream).unwrap();
    let (mut phone, first) = Phone::pair(&link, "Pixel 9").unwrap();
    for message in first {
        page.send(Message::Binary(message.into())).unwrap();
    }
    let mut heard = || {
        let Message::Binary(bytes) = page.read().unwrap() else {
            panic!("not binary")
        };
        phone.take(&bytes).unwrap()
    };
    let [Heard::Reply(last), Heard::Code(code)] = &heard()[..] else {
        panic!("no code")
    };
    let (last, code) = (last.clone(), code.clone());
    page.send(Message::Binary(last.into())).unwrap();
    let size = Event::Resize {
        width: 40,
        height: 12,
    };
    let size = phone.send(&size).unwrap().unwrap();
    page.send(Message::Binary(size.into())).unwrap();

    // The question shows over the panel, on "Don't pair it": Up, then Enter.
    shows(&format!("Pair it only if it shows {code}."));
    terminal.send(b"\x1b[A");
    terminal.send(b"\r");
    let connected = loop {
        let Message::Binary(bytes) = page.read().unwrap() else {
            continue;
        };
        if phone.take(&bytes).unwrap().contains(&Heard::Connected) {
            break true;
        }
    };
    assert!(connected);
    shows("phone connected");
    assert!(serving(), "remote stays on");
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
        "{}\n[remote]\naddress = \"{PAGE}\"\nrelay = \"local\"\nport = {relay}\n",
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
    let room = room(&dir).unwrap();
    let joined = (0..5).any(|_| {
        thread::sleep(Duration::from_secs(1));
        held(relay, &room)
    });
    assert!(joined, "the first session holds the room at its relay");
    // The folder is trusted now, so the second session asks nothing.
    let mut second = Terminal::arguments(&dir, &["--remote"]);
    second.wait_for("· Small ·");
    // "remote · ask" becomes "Remote moved to another session", and only the
    // cells that change are written: the space after "moved" isn't.
    first.wait_for("moved");
    // The first session's relay stops and the second's takes the port; the
    // room is the second session's there.
    let joined = (0..8).any(|_| {
        thread::sleep(Duration::from_secs(1));
        held(relay, &room)
    });
    assert!(joined, "the second session holds the room at its relay");
    assert!(second.quit(), "the second session ends cleanly");
    assert!(first.quit(), "the first session ends cleanly");
}

#[test]
fn remote_turned_on_stays_on_in_the_sessions_clear_and_resume_open_and_a_quit_turns_it_off() {
    let dir = scratch("remote-carried");
    let relay = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = format!(
        "model = \"echo/echo\"\n[remote]\naddress = \"{PAGE}\"\nrelay = \"local\"\nport = {relay}\n"
    );
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · echo");
    terminal.submit("/remote");
    let serving = || TcpStream::connect(("127.0.0.1", relay)).is_ok();
    until(serving, "the relay to serve", || terminal.shown());
    let room = room(&dir).unwrap();
    let joined = || {
        (0..5).any(|_| {
            thread::sleep(Duration::from_secs(1));
            held(relay, &room)
        })
    };
    assert!(joined(), "the session joined its room");
    terminal.submit("a question");
    until(
        || has(&records(&dir), "turn_finished", "turn", &json!(1)),
        "the turn",
        || terminal.shown(),
    );
    terminal.submit("/clear");
    until(
        || fs::read_dir(dir.join("data/sessions")).unwrap().count() == 2,
        "the new session to open",
        || terminal.shown(),
    );
    assert!(joined(), "the new session holds the same room");
    terminal.submit("/resume 1");
    until(
        || {
            records(&dir)
                .iter()
                .any(|record| record["type"] == "resumed")
        },
        "the first session to open again",
        || terminal.shown(),
    );
    assert!(joined(), "the resumed session holds the same room");
    assert!(terminal.quit(), "the session ends cleanly");
    assert!(!serving(), "quitting stopped the relay");
}

#[test]
fn a_session_taken_over_by_another_terminal_turns_its_remote_off() {
    let dir = scratch("remote-taken-over");
    let relay = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = format!(
        "model = \"echo/echo\"\n[remote]\naddress = \"{PAGE}\"\nrelay = \"local\"\nport = {relay}\n"
    );
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let holder = Terminal::bare(&dir);
    holder.trust();
    holder.wait_for("○ ask · echo");
    holder.submit("/remote");
    let serving = || TcpStream::connect(("127.0.0.1", relay)).is_ok();
    until(serving, "the relay to serve", || holder.shown());
    holder.submit("a question");
    until(
        || has(&records(&dir), "turn_finished", "turn", &json!(1)),
        "the turn",
        || holder.shown(),
    );
    let mut claimant = Terminal::arguments(&dir, &["--continue"]);
    holder.wait_for("moved to another terminal");
    until(|| !serving(), "the relay to stop", || holder.shown());
    claimant.wait_for("○ ask · echo");
    assert!(claimant.quit(), "the claimant ends cleanly");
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
    terminal.wait_for("minutes");
    terminal.wait_for("check that it's running");
    terminal.submit("Hello.");
    // The reply's row is drawn over cells that already hold some of its
    // letters, so the turn's end is what's waited for.
    terminal.wait_for("● done");
    assert!(terminal.quit(), "the first session ends cleanly");
    let first = serde_json::to_string(&records(&dir)).unwrap();
    assert!(first.contains("First."), "{first}");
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
        "{}\n[remote]\naddress = \"{PAGE}\"\nrelay = \"local\"\nport = {relay}\n",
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
