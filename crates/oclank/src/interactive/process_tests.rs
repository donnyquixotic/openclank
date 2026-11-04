//! Isolated children exercise the installed hook without altering this
//! test process's hooks, environment or terminal.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic;
use std::sync::{Mutex, OnceLock};
use std::thread::{self, ThreadId};
use std::time::Duration;

use crate::fixture::{KEY, Scratch};

mod terminal;

use terminal::{Terminal, until};

const PATIENCE: Duration = Duration::from_secs(20);
const CHILD_CASE: &str = "OCLANK_UNIT_CASE";
const CHILD_SOCKET: &str = "OCLANK_UNIT_SOCKET";
const CHILD_KEY: &str = "OCLANK_UNIT_KEY";
const PREVIOUS: &str = "EARLIER-HOOK";
const EXPECTED_EXIT: u32 = 77;

/// Where the real interactive invocation is interrupted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Point {
    Unpublished,
    Published,
}

impl Point {
    const fn name(self) -> &'static str {
        match self {
            Self::Unpublished => "unpublished",
            Self::Published => "published",
        }
    }
}

struct Injection {
    point: Point,
    key: String,
    foreground: ThreadId,
    control: Mutex<UnixStream>,
}

static INJECTION: OnceLock<Injection> = OnceLock::new();

pub(super) fn at(point: Point) {
    let Some(injection) = INJECTION.get().filter(|i| i.point == point) else {
        return;
    };
    assert_eq!(thread::current().id(), injection.foreground);
    injection.control.lock().unwrap().write_all(b"I\n").unwrap();
    panic!("injected {}", injection.key);
}

pub(super) fn before_diagnostic(location: &str) {
    if let Some(injection) = INJECTION.get()
        && checkpoint(injection, location).is_err()
    {
        finish(90);
    }
}

fn checkpoint(injection: &Injection, location: &str) -> io::Result<()> {
    let current = thread::current().id();
    let role = if current == injection.foreground {
        "foreground"
    } else {
        "unexpected"
    };
    let mut control = injection
        .control
        .lock()
        .map_err(|_| io::Error::other("control lock poisoned"))?;
    writeln!(control, "H:{role}:{location}")?;
    let mut release = [0];
    control.read_exact(&mut release)?;
    if release != *b"R" {
        return Err(io::Error::other("unexpected release"));
    }
    Ok(())
}

#[expect(
    clippy::exit,
    reason = "the isolated child must bypass libtest's panic output"
)]
fn finish(code: i32) -> ! {
    std::process::exit(code)
}

#[test]
fn child() {
    let Ok(selected) = std::env::var(CHILD_CASE) else {
        return;
    };
    let point = [Point::Unpublished, Point::Published]
        .into_iter()
        .find(|point| point.name() == selected)
        .unwrap();
    let control = UnixStream::connect(std::env::var_os(CHILD_SOCKET).unwrap()).unwrap();
    control.set_read_timeout(Some(PATIENCE)).unwrap();
    control.set_write_timeout(Some(PATIENCE)).unwrap();
    assert!(
        INJECTION
            .set(Injection {
                point,
                key: std::env::var(CHILD_KEY).unwrap(),
                foreground: thread::current().id(),
                control: Mutex::new(control),
            })
            .is_ok()
    );
    panic::set_hook(Box::new(|_| {
        let _ = writeln!(io::stderr().lock(), "{PREVIOUS}");
    }));
    let result = panic::catch_unwind(super::main);
    let expected = result.is_err();
    finish(if expected { 77 } else { 78 });
}

fn exercise(point: Point, key: &str) {
    let scratch = Scratch::created("h");
    fs::set_permissions(&scratch, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = scratch.join("s");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut terminal = Terminal::start(&scratch, &socket, point, key);
    let mut connected = None;
    until(|| match listener.accept() {
        Ok((stream, _)) => {
            connected = Some(stream);
            true
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
        Err(error) => panic!("accepting control: {error}"),
    });
    let stream = connected.unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    stream.set_write_timeout(Some(PATIENCE)).unwrap();
    let mut control = BufReader::new(stream);
    assert_eq!(line(&mut control), "I\n", "the intended injection must run");
    let checkpoint = line(&mut control);
    let location = checkpoint.strip_prefix("H:foreground:").unwrap().trim_end();
    terminal.wait_for(b"\x1b[?25h");
    assert!(terminal.cooked(), "the hook must restore before writing");
    assert_eq!(terminal.flags(), terminal.baseline());
    let before = terminal.output();
    assert!(has(before, b"\x1b[?2004l"));
    assert!(!has(before, b"injected") && !has(before, b"[!]"));
    control.get_mut().write_all(b"R").unwrap();
    assert_eq!(terminal.wait(), EXPECTED_EXIT);
    let output = terminal.output();
    check_output(output, point, key, location);
    assert!(!scratch.join("data/sessions").exists());
}

fn line(control: &mut BufReader<UnixStream>) -> String {
    let mut line = String::new();
    assert!(
        control.take(1024).read_line(&mut line).unwrap() > 0,
        "child closed control"
    );
    assert!(line.len() < 1024 && line.ends_with('\n'));
    line
}

fn has(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|part| part == needle)
}

fn check_output(output: &[u8], point: Point, key: &str, location: &str) {
    let diagnostic = if point == Point::Unpublished {
        "[!]\r\n".to_owned()
    } else {
        let verb = if key == "panicked" {
            "[REDACTED:credential]"
        } else {
            "panicked"
        };
        format!("oclank: {verb} at {location}: injected [REDACTED:credential]\r\n")
    };
    assert_eq!(
        output
            .windows(diagnostic.len())
            .filter(|part| *part == diagnostic.as_bytes())
            .count(),
        1
    );
    for forbidden in [
        key,
        PREVIOUS,
        "stack backtrace",
        "RUST_BACKTRACE",
        "test result:",
    ] {
        assert!(
            !has(output, forbidden.as_bytes()),
            "unexpected {forbidden:?} in {}",
            String::from_utf8_lossy(output)
        );
    }
    let restore = output
        .windows(8)
        .position(|part| part == b"\x1b[?2004l")
        .unwrap();
    let written = output
        .windows(diagnostic.len())
        .position(|part| part == diagnostic.as_bytes())
        .unwrap();
    assert!(restore < written);
    let joined = "oclank: the session stopped unexpectedly\r\n";
    assert!(!has(output, joined.as_bytes()));
}

#[test]
fn unpublished_startup_withholds_the_diagnostic() {
    exercise(Point::Unpublished, KEY);
}

#[test]
fn published_startup_screens_the_diagnostic() {
    for key in [KEY, "panicked"] {
        exercise(Point::Published, key);
    }
}
