//! The binary driven at a pseudo-terminal, as a user runs it: the
//! interactive session needs a terminal on both streams, and what it leaves
//! the terminal in can be seen only from outside the process.

// The crate only compiles as a test, which lets the test exemptions for
// `unwrap`, `expect` and `panic` apply to the helpers; only Unix has the
// pseudo-terminal these tests use.
#![cfg(test)]
#![cfg(unix)]

use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::{Value, json};

/// How long any one thing the session does may take before a test fails.
const PATIENCE: Duration = Duration::from_secs(30);

/// The rows the terminal answers a cursor-position query with.
const ROWS: u16 = 30;

/// The cursor-position query a terminal answers.
const QUERY: &[u8] = b"\x1b[6n";

#[path = "pty/activity.rs"]
mod activity;
#[path = "pty/attention.rs"]
mod attention;
#[path = "pty/config.rs"]
mod config;
#[path = "pty/doctor.rs"]
mod doctor;
#[path = "endpoint/mod.rs"]
mod endpoint;
#[path = "pty/keys.rs"]
mod keys;
#[path = "pty/remote.rs"]
mod remote;
#[path = "pty/reopening.rs"]
mod reopening;
#[path = "pty/resume.rs"]
mod resume;
#[path = "pty/servers.rs"]
mod servers;
#[path = "pty/setup.rs"]
mod setup;
#[path = "pty/start.rs"]
mod start;
#[path = "pty/stopping.rs"]
mod stopping;
#[path = "pty/takeover.rs"]
mod takeover;

/// Draws in scrollback, for a test that reads the conversation's text from
/// what the session writes: scrollback writes each finished line whole,
/// where fullscreen, the default, redraws only the cells that changed.
const SCROLLBACK: &str = "tui = \"scrollback\"\n";

/// A fresh directory for one test, under the system's temporary one.
fn scratch(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let parent =
        std::env::var_os("OPENCLANK_TEST_TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let dir = parent.join(format!("openclank-pty-{name}-{nanos}"));
    for sub in ["config", "data", "work"] {
        fs::create_dir_all(dir.join(sub)).unwrap();
    }
    dir
}

/// Finds cursor-position queries in a byte stream, however the reads split
/// them.
#[derive(Default)]
struct Queries {
    /// The end of the last read that could begin a query.
    tail: Vec<u8>,
}

impl Queries {
    /// How many queries end in `chunk`.
    fn count(&mut self, chunk: &[u8]) -> usize {
        let mut seen = std::mem::take(&mut self.tail);
        seen.extend_from_slice(chunk);
        let found = seen
            .windows(QUERY.len())
            .filter(|window| *window == QUERY)
            .count();
        let keep = (1..QUERY.len())
            .rev()
            .find(|&len| seen.ends_with(&QUERY[..len]))
            .unwrap_or(0);
        self.tail = seen[seen.len() - keep..].to_vec();
        found
    }
}

/// The binary running in a pseudo-terminal, and everything it has written.
/// The terminal's side is `None` once [`Terminal::hang_up`] has closed it.
struct Terminal {
    master: Option<Box<dyn MasterPty + Send>>,
    child: Box<dyn Child + Send + Sync>,
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    output: Arc<Mutex<Vec<u8>>>,
    reader: Option<JoinHandle<()>>,
    hanging_up: Arc<AtomicBool>,
}

impl Terminal {
    /// `openclank` with no arguments, in `dir`'s working directory, on its
    /// configuration and data directories alone.
    fn bare(dir: &Path) -> Self {
        Self::arguments(dir, &[])
    }

    fn arguments(dir: &Path, args: &[&str]) -> Self {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_openclank"));
        command.args(args);
        Self::spawned(dir, command)
    }

    /// `openclank` with no arguments, as [`Terminal::bare`] starts it, but
    /// with `path` as its `PATH`.
    #[cfg(target_os = "linux")]
    fn with_path(dir: &Path, path: &std::ffi::OsStr) -> Self {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_openclank"));
        command.env("PATH", path);
        Self::spawned(dir, command)
    }

    /// `openclank` with `args`, as [`Terminal::arguments`] starts it, but
    /// under a shell that stays a minute after it, as yours does: the
    /// shell leads the terminal's session, so `openclank`'s exit hangs up
    /// nothing it left running.
    fn under_a_shell(dir: &Path, args: &[&str]) -> Self {
        let mut command = CommandBuilder::new("sh");
        command.args([
            "-c",
            "\"$0\" \"$@\"; sleep 60",
            env!("CARGO_BIN_EXE_openclank"),
        ]);
        command.args(args);
        Self::spawned(dir, command)
    }

    /// `openclank` with no arguments, as [`Terminal::bare`] starts it, but
    /// on a terminal that isn't its controlling one, as some harnesses
    /// start it: closing that terminal sends it no SIGHUP.
    fn uncontrolled(dir: &Path) -> Self {
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_openclank"));
        command.set_controlling_tty(false);
        Self::spawned(dir, command)
    }

    /// `command` on a new terminal, in `dir`'s working directory, on its
    /// configuration and data directories alone.
    fn spawned(dir: &Path, mut command: CommandBuilder) -> Self {
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: ROWS,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        // A `PATH` the caller set stays.
        let path = command.get_env("PATH").map_or_else(
            || std::env::var_os("PATH").unwrap_or_default(),
            ToOwned::to_owned,
        );
        command.env_clear();
        command.env("PATH", path);
        command.env("HOME", dir);
        command.env("TERM", "xterm-256color");
        command.env("LANG", "C.UTF-8");
        command.env("OPENCLANK_CONFIG_DIR", dir.join("config"));
        command.env("OPENCLANK_DATA_DIR", dir.join("data"));
        command.env("OPENCLANK_TEST_KEY", endpoint::KEY);
        // No test touches the real keychain.
        command.env("OPENCLANK_NO_KEYCHAIN", "1");
        command.cwd(dir.join("work"));
        let child = pty.slave.spawn_command(command).unwrap();
        let writer = Arc::new(Mutex::new(Some(pty.master.take_writer().unwrap())));
        let output = Arc::new(Mutex::new(Vec::new()));
        let hanging_up = Arc::new(AtomicBool::new(false));
        let mut reader = pty.master.try_clone_reader().unwrap();
        let (sink, replies) = (Arc::clone(&output), Arc::clone(&writer));
        let stop = Arc::clone(&hanging_up);
        let reader = thread::spawn(move || {
            let mut buffer = [0; 4096];
            let mut queries = Queries::default();
            while let Ok(read) = reader.read(&mut buffer) {
                if read == 0 || stop.load(Ordering::SeqCst) {
                    break;
                }
                let chunk = &buffer[..read];
                sink.lock().unwrap().extend_from_slice(chunk);
                // The inline viewport asks where the cursor is; a terminal
                // answers, and without an answer the session waits.
                for _ in 0..queries.count(chunk) {
                    let reply = format!("\x1b[{};1R", ROWS - 5);
                    if let Some(replies) = replies.lock().unwrap().as_mut() {
                        let _ = replies.write_all(reply.as_bytes());
                    }
                }
            }
        });
        Self {
            master: Some(pty.master),
            child,
            writer,
            output,
            reader: Some(reader),
            hanging_up,
        }
    }

    fn send(&self, bytes: &[u8]) {
        let mut writer = self.writer.lock().unwrap();
        let writer = writer.as_mut().unwrap();
        writer.write_all(bytes).unwrap();
        writer.flush().unwrap();
    }

    /// Closes the terminal, as closing its window does, so the session's
    /// side of it hangs up.
    fn hang_up(&mut self) {
        self.hanging_up.store(true, Ordering::SeqCst);
        // The reader stops after its next read, so something has to be
        // drawn: the key typed.
        self.send(b"x");
        let reader = self.reader.take().unwrap();
        until(
            || reader.is_finished(),
            "the reader to stop",
            || self.shown(),
        );
        reader.join().unwrap();
        self.writer.lock().unwrap().take();
        self.master.take();
    }

    /// Waits for the question whether to trust the folder, and trusts it.
    fn trust(&self) {
        // Its screen is drawn cell by cell, so its spaces aren't written.
        self.wait_for("Trust");
        self.send(b"1");
    }

    /// Types `line` and Enter, as a line-reading prompt takes it.
    fn answer(&self, line: &str) {
        self.send(format!("{line}\r").as_bytes());
    }

    /// Pastes `text`, as the session's editor takes it, then Enter.
    fn submit(&self, text: &str) {
        self.send(format!("\x1b[200~{text}\x1b[201~").as_bytes());
        self.send(b"\r");
    }

    /// What has been written so far, as written.
    fn written(&self) -> String {
        String::from_utf8_lossy(&self.output.lock().unwrap()).into_owned()
    }

    /// What has been written so far, its escape sequences left out.
    fn shown(&self) -> String {
        let text = self.written();
        let mut shown = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                // A CSI sequence ends at its first letter, and an OSC one,
                // such as the title, at a bell; others are two characters
                // long.
                if chars.next_if_eq(&'[').is_some() {
                    for next in chars.by_ref() {
                        if next.is_ascii_alphabetic() || next == '~' {
                            break;
                        }
                    }
                } else if chars.next_if_eq(&']').is_some() {
                    chars.by_ref().find(|&next| next == '\x07');
                } else {
                    chars.next();
                }
            } else {
                shown.push(c);
            }
        }
        shown
    }

    /// Waits until the output shows `text`.
    fn wait_for(&self, text: &str) {
        until(
            || self.shown().contains(text),
            &format!("the output to show {text:?}"),
            || self.shown(),
        );
    }

    /// Whether the terminal is in its line-by-line mode with echo.
    fn cooked(&self) -> bool {
        let master = self.master.as_ref().unwrap();
        let termios: libc::termios = master.get_termios().unwrap().into();
        termios.c_lflag & libc::ICANON != 0 && termios.c_lflag & libc::ECHO != 0
    }

    /// Quits with Ctrl+C and says whether the process ended in success.
    /// Ctrl+C quits only once the interface has seen the turn end; until
    /// then it asks for a cancel, which with no turn running does nothing,
    /// so it is sent again until the process ends.
    fn quit(&mut self) -> bool {
        let deadline = Instant::now() + PATIENCE;
        let mut sent: Option<Instant> = None;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.success();
            }
            assert!(
                Instant::now() < deadline,
                "the session did not end: {}",
                self.shown()
            );
            if sent.is_none_or(|at| at.elapsed() >= Duration::from_millis(500)) {
                self.send(b"\x03");
                sent = Some(Instant::now());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Terminal {
    /// Stops a child still running, and reaps it; one already reaped is left
    /// alone, since its process id may belong to another process by now.
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Waits until `done`, failing with `what` and `context()` past the deadline.
fn until(done: impl Fn() -> bool, what: &str, context: impl Fn() -> String) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {}",
            context()
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// Every session record written under `dir`, none before the first session
/// exists.
fn records(dir: &Path) -> Vec<Value> {
    let sessions = match fs::read_dir(dir.join("data/sessions")) {
        Ok(sessions) => sessions,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => panic!("reading the sessions: {error}"),
    };
    let mut records = Vec::new();
    for session in sessions {
        for file in fs::read_dir(session.unwrap().path()).unwrap() {
            let file = file.unwrap();
            if file.file_name() == "session.jsonl" {
                let text = fs::read_to_string(file.path()).unwrap();
                // The last line may still be being written.
                records.extend(
                    text.lines()
                        .filter_map(|line| serde_json::from_str::<Value>(line).ok()),
                );
            }
        }
    }
    records
}

/// Whether `records` hold one of type `kind` whose `field` is `value`.
fn has(records: &[Value], kind: &str, field: &str, value: &Value) -> bool {
    records
        .iter()
        .any(|record| record["type"] == kind && &record[field] == value)
}

/// A local server whose every answer is a failure, so setup's try of the
/// model fails at once, from a server the test owns.
fn failing_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = [0; 8192];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(
                b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
        }
    });
    format!("http://{address}/v1")
}

#[test]
fn a_query_split_across_reads_is_found_once() {
    let stream = b"ab\x1b[6ncd\x1b[6n";
    for cut in 0..=stream.len() {
        let mut queries = Queries::default();
        let (first, second) = stream.split_at(cut);
        assert_eq!(
            queries.count(first) + queries.count(second),
            2,
            "cut at {cut}"
        );
    }
}

#[test]
fn a_configured_session_answers_and_leaves_the_terminal_as_it_found_it() {
    let dir = scratch("configured");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · echo · $0");
    assert!(!terminal.cooked(), "the session runs in raw mode");
    terminal.submit("ping from the test");
    until(
        || {
            has(
                &records(&dir),
                "turn_finished",
                "reason",
                &json!("completed"),
            )
        },
        "the turn to complete",
        || terminal.shown(),
    );
    let answered = records(&dir).iter().any(|record| {
        record["type"] == "model_output"
            && record["content"].to_string().contains("ping from the test")
    });
    assert!(answered, "the echo's answer is recorded");
    assert!(terminal.quit(), "the session ends cleanly");
    assert!(
        terminal.cooked(),
        "the terminal is back in its line mode with echo"
    );
    assert!(has(&records(&dir), "shutdown", "reason", &json!("quit")));
}

#[test]
fn doctor_reports_inside_the_session_and_starts_no_server_again() {
    let dir = scratch("doctor-in-session");
    // A server that only counts its starts, a line each.
    let script = dir.join("count.py");
    let starts = dir.join("starts");
    fs::write(
        &script,
        "import sys\nopen(sys.argv[1], 'a').write('start\\n')\n",
    )
    .unwrap();
    fs::write(
        dir.join("config/config.toml"),
        format!(
            "model = \"echo/echo\"\n{SCROLLBACK}[mcp_servers.count]\ncommand = \"python3\"\nargs = [{script:?}, {starts:?}]\n"
        ),
    )
    .unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · echo");
    terminal.submit("/doctor");
    terminal.wait_for("Checking.");
    terminal.wait_for("ok    commands");
    terminal.wait_for("fail  mcp count");
    assert_eq!(
        fs::read_to_string(&starts).unwrap(),
        "start\n",
        "started once"
    );
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn the_first_openclank_sets_up_and_then_opens_the_session_it_set_up() {
    let dir = scratch("first-run");
    let mut terminal = Terminal::bare(&dir);
    terminal.wait_for("Endpoints:");
    // A local server.
    terminal.answer("13");
    terminal.wait_for("Base URL");
    terminal.answer(&failing_server());
    terminal.wait_for("nothing for none");
    terminal.answer("");
    terminal.wait_for("Model, as the endpoint names it");
    terminal.answer("qwen3-coder");
    terminal.wait_for("Save anyway?");
    terminal.answer("y");
    terminal.wait_for("Saved ");
    assert!(dir.join("config/config.toml").exists());
    terminal.wait_for("Add Context7");
    terminal.answer("n");
    terminal.trust();
    until(
        || records(&dir).iter().any(|record| record["type"] == "mode"),
        "the session to start",
        || terminal.shown(),
    );
    // The status line names the model by its short name, and shows tokens
    // in place of a cost for a server on this computer.
    terminal.wait_for("○ ask · qwen3-coder · 0 tokens");
    assert!(terminal.quit(), "the session ends cleanly");
    assert!(terminal.cooked());
    assert!(has(&records(&dir), "shutdown", "reason", &json!("quit")));
}

#[test]
fn model_names_the_sessions_model_over_the_configured_one() {
    let dir = scratch("model-flag");
    fs::write(
        dir.join("config/config.toml"),
        "model = \"echo/configured\"\n",
    )
    .unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--model", "echo/echo"]);
    terminal.trust();
    terminal.wait_for("○ ask · echo · $0");
    assert!(
        has(
            &records(&dir),
            "header",
            "model",
            &json!({"endpoint": "echo", "model": "echo", "effort": null})
        ),
        "{:?}",
        records(&dir)
    );
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn a_folder_you_do_not_trust_starts_no_session_and_is_asked_again() {
    let dir = scratch("untrusted");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    for _ in 0..2 {
        let mut terminal = Terminal::bare(&dir);
        terminal.wait_for("Trust");
        terminal.send(b"2");
        terminal.wait_for("is not trusted; nothing was started");
        let written = terminal.written();
        let asked = written.find("Folder").unwrap();
        assert!(
            written[..asked].contains("\x1b[?1049h"),
            "asked on a screen of its own"
        );
        assert!(
            written[asked..].contains("\x1b[?1049l"),
            "which is left once answered"
        );
        assert_ne!(terminal.child.wait().unwrap().exit_code(), 0);
    }
    assert_eq!(records(&dir), Vec::<Value>::new());
}

#[test]
fn up_reaches_what_an_earlier_session_in_the_folder_sent() {
    let dir = scratch("prompt-history");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut first = Terminal::bare(&dir);
    first.trust();
    first.wait_for("○ ask · echo · $0");
    first.submit("remembered-across-sessions");
    until(
        || {
            records(&dir)
                .iter()
                .any(|record| record["type"] == "turn_finished")
        },
        "the turn to end",
        || first.shown(),
    );
    assert!(first.quit());
    let mut second = Terminal::bare(&dir);
    second.wait_for("○ ask · echo · $0");
    let before = second.shown().matches("remembered-across-sessions").count();
    second.send(b"\x1b[A");
    until(
        || second.shown().matches("remembered-across-sessions").count() > before,
        "Up to bring it back",
        || second.shown(),
    );
    assert!(second.quit());
}

#[test]
fn sigterm_while_the_trust_question_is_open_restores_the_terminal() {
    let dir = scratch("trust-sigterm");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.wait_for("Trust");
    let pid = terminal.child.process_id().unwrap().to_string();
    let sent = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    assert!(sent.success());
    terminal.wait_for("is not trusted; nothing was started");
    assert_ne!(terminal.child.wait().unwrap().exit_code(), 0);
    let written = terminal.written();
    let asked = written.find("Folder").unwrap();
    assert!(written[asked..].contains("\x1b[?1049l"), "the screen left");
    assert!(terminal.cooked(), "raw mode left");
    assert_eq!(records(&dir), Vec::<Value>::new());
}

#[test]
fn closing_the_terminal_while_the_trust_question_is_open_ends_the_process() {
    let dir = scratch("trust-closed");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.wait_for("Trust");
    terminal.hang_up();
    let deadline = Instant::now() + PATIENCE;
    while terminal.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the process did not end");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(records(&dir), Vec::<Value>::new());
}

#[test]
fn closing_the_terminal_while_a_server_starts_leaves_no_server_running() {
    let dir = scratch("server-closed");
    let pid = dir.join("server.pid");
    fs::write(
        dir.join("config/config.toml"),
        format!(
            "model = \"echo/echo\"\n[mcp_servers.slow]\ncommand = \"sh\"\nargs = [\"-c\", \"echo $$ > {}; exec sleep 60\"]\n",
            pid.display()
        ),
    )
    .unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    until(|| pid.exists(), "the server to start", || terminal.shown());
    terminal.hang_up();
    let deadline = Instant::now() + PATIENCE;
    while terminal.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the process did not end");
        thread::sleep(Duration::from_millis(20));
    }
    let server = fs::read_to_string(&pid).unwrap();
    let alive = std::process::Command::new("kill")
        .args(["-0", server.trim()])
        .status()
        .unwrap()
        .success();
    assert!(!alive, "the server {} outlived the session", server.trim());
}

#[test]
fn a_trusted_folder_is_not_asked_again_and_init_is_named_only_the_first_time() {
    let dir = scratch("trusted");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    // Your own instructions don't stand in for the project's.
    fs::write(dir.join("config/AGENTS.md"), "Mine.\n").unwrap();
    let mut first = Terminal::bare(&dir);
    first.trust();
    first.wait_for("No AGENTS.md here · /init drafts one");
    first.wait_for("○ ask · echo · $0");
    assert!(first.quit());
    let mut second = Terminal::bare(&dir);
    second.wait_for("○ ask · echo · $0");
    let shown = second.shown();
    assert!(
        !shown.contains("Trust") && !shown.contains("/init"),
        "{shown}"
    );
    // The Status tab says the project has no instructions; a redraw writes
    // only the cells that changed, so the words are matched without spaces
    // or the last letter, which the Config tab may have left there.
    second.submit("/config");
    second.send(b"\t");
    until(
        || second.shown().replace(' ', "").contains("instructions:non"),
        "the Status tab's project instructions",
        || second.shown(),
    );
    second.send(b"\x1b");
    assert!(second.quit());
}
