//! Isolated children exercise completion and panic restoration without changing this test process's hooks, environment or terminal.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, ThreadId};
use std::time::Duration;

use openclank_core::frontend::{Command, Event, EventKind};
use openclank_core::record::{self, Conversation, RecordBody};
use openclank_core::redact::Redactor;
use rustix::process::Signal;

use crate::fixture::{KEY, Scratch};

mod terminal;

use terminal::{Terminal, until};

const PATIENCE: Duration = Duration::from_secs(20);
const CHILD_CASE: &str = "OPENCLANK_UNIT_CASE";
const CHILD_SOCKET: &str = "OPENCLANK_UNIT_SOCKET";
const CHILD_KEY: &str = "OPENCLANK_UNIT_KEY";
const PREVIOUS: &str = "EARLIER-HOOK";
const EXPECTED_EXIT: u32 = 77;

/// Where the real interactive invocation is interrupted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Point {
    Unpublished,
    Published,
    Foreground,
    Engine,
    /// After `/clear` ended the session, before the next one starts.
    Reopening,
    /// As the next session looks whether the folder is trusted, where it
    /// waits. Nothing panics there.
    Trusting,
    /// Inside `/setup`, after the session ended.
    Setup,
    /// After the session ended, with the interface still reading keys.
    /// Nothing panics there.
    Ended,
}

impl Point {
    const fn name(self) -> &'static str {
        match self {
            Self::Unpublished => "unpublished",
            Self::Published => "published",
            Self::Foreground => "foreground",
            Self::Engine => "engine",
            Self::Reopening => "reopening",
            Self::Trusting => "trusting",
            Self::Setup => "setup",
            Self::Ended => "ended",
        }
    }

    const fn running(self) -> bool {
        matches!(
            self,
            Self::Foreground | Self::Engine | Self::Reopening | Self::Setup
        )
    }
}

struct Injection {
    point: Point,
    key: String,
    foreground: ThreadId,
    engine: OnceLock<ThreadId>,
    /// Held at [`Point::Ended`], so the interface doesn't see the end.
    events: OnceLock<mpsc::Sender<Event>>,
    control: Mutex<UnixStream>,
    resize: bool,
    notification: UnixStream,
    hook_announced: OnceLock<()>,
}

static INJECTION: OnceLock<Injection> = OnceLock::new();

pub(super) fn register_engine() {
    if let Some(injection) = INJECTION.get() {
        injection.engine.set(thread::current().id()).unwrap();
    }
}

/// Keeps the interface reading keys after the session ended, as a session
/// that ends while it waits for one does.
pub(super) fn on_channel(events: &mpsc::Sender<Event>) {
    if let Some(injection) = INJECTION.get().filter(|i| i.point == Point::Ended) {
        injection.events.set(events.clone()).unwrap();
    }
}

/// At [`Point::Reopening`] when the view was `kept` up.
pub(super) fn reopening(kept: bool) {
    if kept {
        at(Point::Reopening);
    }
}

/// Tells the test that a session whose view was `kept` up looks whether the
/// folder is trusted, and waits there for the process to end.
pub(super) fn trusting(kept: bool) {
    if let Some(injection) = INJECTION
        .get()
        .filter(|i| kept && i.point == Point::Trusting)
    {
        injection.control.lock().unwrap().write_all(b"T\n").unwrap();
        loop {
            thread::park();
        }
    }
}

/// Tells the test that the session ended.
pub(super) fn session_ended() {
    if let Some(injection) = INJECTION.get().filter(|i| i.point == Point::Ended) {
        injection.control.lock().unwrap().write_all(b"E\n").unwrap();
    }
}

pub(super) fn on_event(event: &Event) {
    if matches!(&event.kind, EventKind::Record(appended)
        if matches!(appended.record.body, RecordBody::TurnStarted(_)))
    {
        at(Point::Engine);
    }
}

pub(super) fn on_command(command: &Command) {
    if matches!(command, Command::Submit(_)) {
        at(Point::Foreground);
    }
}

pub(super) fn at(point: Point) {
    let Some(injection) = INJECTION.get().filter(|i| i.point == point) else {
        return;
    };
    let expected = if point == Point::Engine {
        *injection.engine.get().unwrap()
    } else {
        injection.foreground
    };
    assert_eq!(thread::current().id(), expected);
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

/// Tells the test how the interface returned, with its error when it failed.
pub(super) fn interface_returned(error: Option<String>) {
    if let Some(injection) = INJECTION.get().filter(|injection| injection.resize) {
        until(|| injection.hook_announced.get().is_some());
        let mut notification = &injection.notification;
        let line = error.map_or_else(|| "U:ok\n".to_owned(), |error| format!("U:error:{error}\n"));
        notification.write_all(line.as_bytes()).unwrap();
    }
}

fn checkpoint(injection: &Injection, location: &str) -> io::Result<()> {
    let current = thread::current().id();
    let role = if Some(&current) == injection.engine.get() {
        "engine"
    } else if current == injection.foreground {
        "foreground"
    } else {
        "unexpected"
    };
    let mut control = injection
        .control
        .lock()
        .map_err(|_| io::Error::other("control lock poisoned"))?;
    writeln!(control, "H:{role}:{location}")?;
    let _ = injection.hook_announced.set(());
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
    let resize = selected == "engine-resize";
    let selected = if resize { "engine" } else { &selected };
    let point = [
        Point::Unpublished,
        Point::Published,
        Point::Foreground,
        Point::Engine,
        Point::Reopening,
        Point::Trusting,
        Point::Setup,
        Point::Ended,
    ]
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
                engine: OnceLock::new(),
                events: OnceLock::new(),
                resize,
                notification: control.try_clone().unwrap(),
                hook_announced: OnceLock::new(),
                control: Mutex::new(control),
            })
            .is_ok()
    );
    panic::set_hook(Box::new(|_| {
        let _ = writeln!(io::stderr().lock(), "{PREVIOUS}");
    }));
    let result = panic::catch_unwind(|| {
        super::main(
            crate::launch::Opening::New,
            &super::Flags {
                mode: None,
                model: None,
                sandboxing: crate::launch::Sandboxing::On,
                remote: false,
            },
        )
    });
    let expected = match result {
        Ok(code) => point == Point::Engine && code == ExitCode::FAILURE,
        Err(_) => !matches!(point, Point::Engine | Point::Ended),
    };
    finish(if expected { 77 } else { 78 });
}

fn exercise(point: Point, key: &str) {
    exercise_with_resize(point, key, false);
}

fn exercise_with_resize(point: Point, key: &str, resize: bool) {
    let scratch = Scratch::created("h");
    let (mut terminal, mut control) = start(&scratch, point, key, resize);
    let mut restore_start = 0;
    if point.running() {
        terminal.wait_for(b"Small");
        assert!(
            !terminal.cooked(),
            "the running interface must be in raw mode"
        );
        restore_start = terminal.output().len();
        terminal.send(match point {
            Point::Reopening => b"/clear\r",
            Point::Setup => b"/setup\r",
            _ => b"check\r",
        });
    }
    assert_eq!(
        line(&mut control, &mut terminal),
        "I\n",
        "the intended injection must run"
    );
    let checkpoint = line(&mut control, &mut terminal);
    let role = if point == Point::Engine {
        "engine"
    } else {
        "foreground"
    };
    let location = checkpoint
        .strip_prefix(&format!("H:{role}:"))
        .unwrap()
        .trim_end();
    if resize {
        terminal.resize();
        let returned = line(&mut control, &mut terminal);
        if returned != "U:ok\n" {
            // The terminal's state as the failure left it, for diagnosis.
            let state = format!(
                "cooked {}, flags {:#x} (baseline {:#x}), output tail {:?}",
                terminal.cooked(),
                terminal.flags(),
                terminal.baseline(),
                String::from_utf8_lossy(
                    &terminal.output()[terminal.output().len().saturating_sub(400)..]
                ),
            );
            control.get_mut().write_all(b"R").unwrap();
            assert_eq!(terminal.wait(), EXPECTED_EXIT);
            panic!(
                "the interface must stop successfully before joining the engine: {returned:?}; {state}"
            );
        }
    }
    terminal.wait_for_after(b"\x1b[?25h", restore_start);
    assert!(terminal.cooked(), "the hook must restore before writing");
    assert_eq!(terminal.flags(), terminal.baseline());
    let before = terminal.output();
    assert!(has(&before[restore_start..], b"\x1b[?2004l"));
    if point.running() {
        let left = left(&before[restore_start..]);
        assert_eq!(left, 1, "the fullscreen view is left once");
    }
    assert!(!has(before, b"injected") && !has(before, b"openclank: panicked"));
    let diagnostic_start = before.len();
    control.get_mut().write_all(b"R").unwrap();
    assert_eq!(terminal.wait(), EXPECTED_EXIT);
    let output = terminal.output();
    check_output(output, diagnostic_start, point, key, location);
    check_record(&scratch, point);
}

/// Starts the child for `point`, and returns its terminal and control.
fn start(
    scratch: &Path,
    point: Point,
    key: &str,
    resize: bool,
) -> (Terminal, BufReader<UnixStream>) {
    fs::set_permissions(scratch, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = scratch.join("s");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let terminal = Terminal::start(scratch, &socket, point, key, resize);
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
    // On BSD, accepted sockets inherit the listener's nonblocking flag.
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    stream.set_write_timeout(Some(PATIENCE)).unwrap();
    (terminal, BufReader::new(stream))
}

/// The child's next control line, waited for while the terminal answers
/// the cursor queries the interface makes whenever its viewport changes,
/// which it would otherwise wait on until it fails.
fn line(control: &mut BufReader<UnixStream>, terminal: &mut Terminal) -> String {
    control
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(10)))
        .unwrap();
    until(|| {
        terminal.answer();
        match control.fill_buf() {
            Ok(_) => true,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                false
            }
            Err(error) => panic!("reading control: {error}"),
        }
    });
    control.get_ref().set_read_timeout(Some(PATIENCE)).unwrap();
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

/// How often `output` leaves the fullscreen view.
fn left(output: &[u8]) -> usize {
    let leave = b"\x1b[?1049l";
    output
        .windows(leave.len())
        .filter(|part| part == leave)
        .count()
}

fn check_output(output: &[u8], diagnostic_start: usize, point: Point, key: &str, location: &str) {
    let diagnostic = if matches!(point, Point::Unpublished | Point::Setup) {
        format!("openclank: panicked at {location}\r\n")
    } else {
        let verb = if key == "panicked" {
            "[REDACTED:credential]"
        } else {
            "panicked"
        };
        format!("openclank: {verb} at {location}: injected [REDACTED:credential]\r\n")
    };
    if !point.running() {
        assert_eq!(&output[diagnostic_start..], diagnostic.as_bytes());
    }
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
    let ending = if key == "unexpectedly" {
        "[REDACTED:credential]"
    } else {
        "unexpectedly"
    };
    let joined = format!("openclank: the session stopped {ending}\r\n");
    let mut errors = output
        .windows(joined.len())
        .enumerate()
        .filter_map(|(position, part)| (part == joined.as_bytes()).then_some(position));
    let first = errors.next();
    assert_eq!(first.is_some(), point == Point::Engine);
    if let Some(position) = first {
        assert!(position > written);
    }
    assert!(errors.next().is_none());
}

fn check_record(scratch: &Path, point: Point) {
    let sessions = scratch.join("data/sessions");
    if !point.running() {
        assert!(!sessions.exists());
        return;
    }
    let mut directories = fs::read_dir(&sessions).unwrap();
    let id = directories.next().unwrap().unwrap().file_name();
    assert!(directories.next().is_none());
    let id = id.to_str().unwrap().parse().unwrap();
    let opened = record::open(&sessions, id, Arc::new(Redactor::new())).unwrap();
    assert!(
        !opened
            .records
            .iter()
            .any(|record| matches!(record.body, RecordBody::Repair(_)))
    );
    for (expected, record) in (1..).zip(&opened.records) {
        assert_eq!(record.seq.0, expected);
    }
    let conversation = Conversation::of(&opened.records).unwrap();
    assert_eq!(
        conversation.open_turn,
        (point == Point::Engine).then_some(1)
    );
    if point == Point::Engine {
        assert!(matches!(
            opened.records.last().unwrap().body,
            RecordBody::TurnStarted(_)
        ));
    }
}

#[test]
fn unpublished_startup_leaves_the_message_out_of_the_diagnostic() {
    exercise(Point::Unpublished, KEY);
}

#[test]
fn published_startup_redacts_the_diagnostic() {
    for key in [KEY, "panicked"] {
        exercise(Point::Published, key);
    }
}

#[test]
fn foreground_restores_before_the_redacted_diagnostic() {
    for key in [KEY, "panicked"] {
        exercise(Point::Foreground, key);
    }
}

#[test]
fn engine_restores_before_the_redacted_diagnostic() {
    for key in [KEY, "panicked", "unexpectedly"] {
        exercise(Point::Engine, key);
    }
}

#[test]
fn a_panic_before_the_next_session_starts_restores_before_the_redacted_diagnostic() {
    exercise(Point::Reopening, KEY);
}

#[test]
fn setup_leaves_the_message_out_of_the_diagnostic() {
    exercise(Point::Setup, KEY);
}

#[test]
fn resizing_after_the_engine_hook_keeps_the_terminal_restored() {
    exercise_with_resize(Point::Engine, KEY, true);
}

#[test]
fn a_hang_up_as_the_next_session_looks_whether_the_folder_is_trusted_leaves_the_view() {
    let scratch = Scratch::created("h");
    let (mut terminal, mut control) = start(&scratch, Point::Trusting, KEY, false);
    terminal.wait_for(b"Small");
    let before = terminal.output().len();
    terminal.send(b"/clear\r");
    assert_eq!(line(&mut control, &mut terminal), "T\n");
    terminal.signal(Signal::HUP);
    assert_eq!(terminal.wait(), 1);
    assert_eq!(left(&terminal.output()[before..]), 1);
}

#[test]
fn sigterm_then_a_closed_terminal_ends_an_interface_still_reading_keys() {
    let scratch = Scratch::created("h");
    let (mut terminal, mut control) = start(&scratch, Point::Ended, KEY, false);
    terminal.wait_for(b"Small");
    terminal.signal(Signal::TERM);
    assert_eq!(line(&mut control, &mut terminal), "E\n");
    terminal.hang_up();
    assert_eq!(
        terminal.wait(),
        0,
        "the process must end as SIGTERM ends it"
    );
}
