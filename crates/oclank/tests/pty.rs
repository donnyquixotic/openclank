//! The binary driven at a pseudo-terminal, as a user runs it: the
//! interactive session needs a terminal on both streams, and what it leaves
//! the terminal in can be seen only from outside the process.

// The crate only compiles as a test, which lets the test exemptions for
// `unwrap`, `expect` and `panic` apply to the helpers; only Unix has the
// pseudo-terminal these tests use.
#![cfg(test)]
#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// How long any one thing the session does may take before a test fails.
const PATIENCE: Duration = Duration::from_secs(30);

/// The rows the terminal answers a cursor-position query with.
const ROWS: u16 = 30;

/// A fresh directory for one test, under the system's temporary one.
fn scratch(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("oclank-pty-{name}-{nanos}"));
    for sub in ["config", "data", "work"] {
        fs::create_dir_all(dir.join(sub)).unwrap();
    }
    dir
}

/// The binary running in a pseudo-terminal, and everything it has written.
struct Terminal {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    output: Arc<Mutex<Vec<u8>>>,
}

impl Terminal {
    /// `oclank` with no arguments, in `dir`'s working directory, on its
    /// configuration and data directories alone.
    fn bare(dir: &Path) -> Self {
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: ROWS,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_oclank"));
        command.env_clear();
        command.env("PATH", std::env::var_os("PATH").unwrap_or_default());
        command.env("HOME", dir);
        command.env("TERM", "xterm-256color");
        command.env("OCLANK_CONFIG_DIR", dir.join("config"));
        command.env("OCLANK_DATA_DIR", dir.join("data"));
        command.cwd(dir.join("work"));
        let child = pty.slave.spawn_command(command).unwrap();
        let writer = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut reader = pty.master.try_clone_reader().unwrap();
        let (sink, replies) = (Arc::clone(&output), Arc::clone(&writer));
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(read) = reader.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                let chunk = &buffer[..read];
                sink.lock().unwrap().extend_from_slice(chunk);
                // The inline viewport asks where the cursor is; a terminal
                // answers, and without an answer the session waits.
                for _ in chunk.windows(4).filter(|window| *window == b"\x1b[6n") {
                    let reply = format!("\x1b[{};1R", ROWS - 5);
                    let _ = replies.lock().unwrap().write_all(reply.as_bytes());
                }
            }
        });
        Self {
            master: pty.master,
            child,
            writer,
            output,
        }
    }

    fn send(&self, bytes: &[u8]) {
        let mut writer = self.writer.lock().unwrap();
        writer.write_all(bytes).unwrap();
        writer.flush().unwrap();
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

    /// What has been written so far, its escape sequences left out.
    fn shown(&self) -> String {
        let bytes = self.output.lock().unwrap().clone();
        let text = String::from_utf8_lossy(&bytes);
        let mut shown = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                // A CSI sequence ends at its first letter; others are two
                // characters long.
                if chars.next_if_eq(&'[').is_some() {
                    for next in chars.by_ref() {
                        if next.is_ascii_alphabetic() || next == '~' {
                            break;
                        }
                    }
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
        let termios: libc::termios = self.master.get_termios().unwrap().into();
        termios.c_lflag & libc::ICANON != 0 && termios.c_lflag & libc::ECHO != 0
    }

    /// Waits for the process to end and says whether it succeeded.
    fn exit(&mut self) -> bool {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.success();
            }
            assert!(
                Instant::now() < deadline,
                "the session did not end: {}",
                self.shown()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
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

/// The text of every session record written under `dir`.
fn records(dir: &Path) -> String {
    let mut text = String::new();
    let Ok(sessions) = fs::read_dir(dir.join("data/sessions")) else {
        return text;
    };
    for session in sessions.flatten() {
        for file in fs::read_dir(session.path()).into_iter().flatten().flatten() {
            if file.file_name().to_string_lossy().starts_with("records-") {
                text.push_str(&fs::read_to_string(file.path()).unwrap_or_default());
            }
        }
    }
    text
}

#[test]
fn a_configured_session_answers_and_leaves_the_terminal_as_it_found_it() {
    let dir = scratch("configured");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.wait_for("echo/echo");
    assert!(!terminal.cooked(), "the session runs in raw mode");
    terminal.submit("ping from the test");
    until(
        || records(&dir).contains("\"type\":\"turn_finished\""),
        "the turn to finish",
        || terminal.shown(),
    );
    // Ctrl+C with nothing typed and no turn running quits.
    terminal.send(b"\x03");
    assert!(terminal.exit(), "the session ends cleanly");
    assert!(
        terminal.cooked(),
        "the terminal is back in its line mode with echo"
    );
    let record = records(&dir);
    assert!(record.contains("ping from the test"));
    assert!(record.contains("\"type\":\"shutdown\""));
}

#[test]
fn the_first_oclank_sets_up_and_then_opens_the_session_it_set_up() {
    let dir = scratch("first-run");
    let mut terminal = Terminal::bare(&dir);
    terminal.wait_for("Endpoints:");
    terminal.answer("3");
    terminal.wait_for("Base URL");
    // Nothing listens on the discard port, so the try fails at once.
    terminal.answer("http://127.0.0.1:9/v1");
    terminal.wait_for("nothing for none");
    terminal.answer("");
    terminal.wait_for("Model, as the endpoint names it");
    terminal.answer("qwen3-coder");
    terminal.wait_for("Save anyway?");
    terminal.answer("y");
    terminal.wait_for("Saved ");
    terminal.wait_for("local/qwen3-coder · ask");
    assert!(dir.join("config/config.toml").exists());
    until(
        || records(&dir).contains("\"type\":\"bindings\""),
        "the session to start",
        || terminal.shown(),
    );
    terminal.send(b"\x03");
    assert!(terminal.exit(), "the session ends cleanly");
    assert!(terminal.cooked());
}
