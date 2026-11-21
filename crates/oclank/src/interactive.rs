//! `oclank` at a terminal: a session in the inline interface, new or
//! resumed. The engine runs on its own thread and the interface on this
//! one; the session ends when the user quits or the interface stops, and
//! what went wrong is said once the terminal is restored. A session picked
//! with `/resume` opens once the current one has ended.

use std::io::{self, Write};
use std::panic;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, RwLock, mpsc as std_mpsc};
use std::thread;

use oclank_core::frontend::Command;
use oclank_core::record::SessionId;
use oclank_core::redact::Redactor;
use oclank_core::session::{Ending, EventSink, SessionError};
use oclank_tui::App;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::launch::{self, LaunchError, Mode, Opening, Sandboxing};
use crate::report;

/// Why the interactive session could not run.
#[derive(Debug, thiserror::Error)]
enum InteractiveError {
    #[error(transparent)]
    Launch(#[from] LaunchError),
    #[error("starting the runtime: {0}")]
    Runtime(io::Error),
    #[error("the terminal: {0}")]
    Terminal(io::Error),
    #[error("the session stopped unexpectedly")]
    Engine,
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// The keys the panic hook redacts with, once a session holds them.
type Known = RwLock<Option<Redactor>>;

/// Runs the interactive session `opening` names, then each one `/resume`
/// picks, each starting in the mode `mode` names or the configuration's,
/// and returns the exit code.
pub(crate) fn main(opening: Opening, mode: Option<Mode>, sandboxing: Sandboxing) -> ExitCode {
    // As in `exec`: every key read joins this redactor, and a failure is
    // redacted with what was known when it happened.
    let mut redactor = Redactor::new();
    let known = Arc::new(RwLock::new(None));
    install_panic_hook(Arc::clone(&known));
    let mut opening = opening;
    loop {
        match run(opening, mode, sandboxing, &mut redactor, &known) {
            Ok(None) => return ExitCode::SUCCESS,
            Ok(Some(picked)) => opening = Opening::Resume(picked),
            Err(error) => {
                report::failure(&error, &redactor);
                return ExitCode::FAILURE;
            }
        }
    }
}

/// Installs, for the rest of the process and every thread, the hook that
/// restores the terminal on a panic and then writes one line: the panic's
/// location and message, redacted by `known` once it holds the session's
/// keys, and the location alone before, since a panic while a key is being
/// read could quote it. No earlier hook runs and no backtrace is printed.
fn install_panic_hook(known: Arc<Known>) {
    panic::set_hook(Box::new(move |info| {
        oclank_tui::restore();
        let location = info
            .location()
            .map_or_else(String::new, ToString::to_string);
        let message = info.payload_as_str().unwrap_or("a panic without a message");
        // A panic while the keys are being replaced finds them busy, and
        // writes the location alone.
        let held = known.try_read().ok();
        let line = panic_line(
            held.as_ref().and_then(|held| held.as_ref()),
            &location,
            message,
        );
        #[cfg(all(test, unix))]
        process_tests::before_diagnostic(&location);
        // Best effort: nothing is left to report a failed write to.
        let _ = io::stderr().lock().write_all(line.as_bytes());
    }));
}

/// The one line a panic writes: redacted by `known`, or without the message
/// when no redactor holds the keys.
fn panic_line(known: Option<&Redactor>, location: &str, message: &str) -> String {
    known.map_or_else(
        || format!("oclank: panicked at {location}\n"),
        |redactor| {
            let line = format!("oclank: panicked at {location}: {message}");
            format!("{}\n", redactor.redact(&line))
        },
    )
}

/// Runs one session to its end, and returns the session `/resume` picked
/// to open next, if any.
fn run(
    opening: Opening,
    mode: Option<Mode>,
    sandboxing: Sandboxing,
    redactor: &mut Redactor,
    known: &Known,
) -> Result<Option<SessionId>, InteractiveError> {
    let mut place = launch::place(opening)?;
    let connection = launch::connection_at(&place, None, redactor)?;
    let mode = launch::mode(mode, connection.mode);
    #[cfg(all(test, unix))]
    process_tests::at(process_tests::Point::Unpublished);
    // No key is read after this until the next session, so the hook's copy
    // holds every one.
    if let Ok(mut held) = known.write() {
        *held = Some(redactor.clone());
    }
    #[cfg(all(test, unix))]
    process_tests::at(process_tests::Point::Published);
    let mut app = App::new(Arc::clone(&connection.redactor));
    if let Some(personal) = place.personal() {
        app = app.with_personal(Box::new(personal));
    }
    let mut app = app
        .with_full_auto(sandboxing.full_auto(connection.network))
        .with_models(connection.models.names())
        .with_reasoning(connection.models.reasoning())
        .with_listing(connection.models.listing())
        .with_view(connection.view)
        .with_screen(connection.tui)
        .with_settings(place.settings())
        .with_git_root(place.git_root().map(Path::to_owned))
        .with_sessions(std::mem::take(&mut place.others));
    let (sink, events) = std_mpsc::channel();
    // The interface may be gone when an event comes; the record holds it.
    let events_sink: EventSink = Box::new(move |event| {
        #[cfg(all(test, unix))]
        process_tests::on_event(&event);
        let _ = sink.send(event);
    });
    let started = launch::start(
        place,
        connection,
        mode,
        sandboxing,
        events_sink,
        launch::Interaction::Terminal,
    )?;
    app.history(&started.history);
    let session = started.session;
    let runtime = launch::runtime().map_err(InteractiveError::Runtime)?;
    let (sender, commands) = mpsc::channel(64);
    let engine = thread::spawn(move || {
        #[cfg(all(test, unix))]
        process_tests::register_engine();
        runtime.block_on(session.run(commands, Ending::Interactive, CancellationToken::new()))
    });
    let mut send = |command: Command| {
        #[cfg(all(test, unix))]
        process_tests::on_command(&command);
        // A session that stopped takes no more commands; its events say so.
        let _ = sender.blocking_send(command);
    };
    let shown = oclank_tui::run(&mut app, &events, &mut send);
    #[cfg(all(test, unix))]
    process_tests::interface_returned(shown.as_ref().err().map(|error| format!("{error:?}")));
    // A closed channel ends an interactive session as a quit, so an
    // interface that failed still leaves a clean shutdown behind it.
    drop(sender);
    let ended = engine.join().map_err(|_| InteractiveError::Engine)?;
    shown.map_err(InteractiveError::Terminal)?;
    ended.map_err(InteractiveError::Session)?;
    Ok(app.resume_picked())
}

#[cfg(test)]
mod tests {
    use oclank_core::redact::Redactor;

    use super::panic_line;

    #[test]
    fn a_panic_is_one_redacted_line_once_the_keys_are_held() {
        assert_eq!(
            panic_line(None, "src/a.rs:1:2", "saw abcdefgh-1234"),
            "oclank: panicked at src/a.rs:1:2\n"
        );
        let mut known = Redactor::new();
        assert_eq!(known.add_key("abcdefgh-1234"), Ok(()));
        assert_eq!(
            panic_line(Some(&known), "src/a.rs:1:2", "saw abcdefgh-1234"),
            "oclank: panicked at src/a.rs:1:2: saw [REDACTED:credential]\n"
        );
        let mut colliding = Redactor::new();
        assert_eq!(colliding.add_key("panicked"), Ok(()));
        assert_eq!(
            panic_line(Some(&colliding), "src/a.rs:1:2", "boom"),
            "oclank: [REDACTED:credential] at src/a.rs:1:2: boom\n"
        );
    }
}

#[cfg(test)]
#[cfg(unix)]
mod process_tests;
