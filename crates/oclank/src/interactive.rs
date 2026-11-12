//! `oclank` at a terminal: one session in the inline interface, on the
//! configured model. The engine runs on its own thread and the interface on
//! this one; the session ends when the user quits or the interface stops,
//! and what went wrong is said once the terminal is restored.

use std::io::{self, Write};
use std::panic;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock, mpsc as std_mpsc};
use std::thread;

use oclank_core::frontend::Command;
use oclank_core::record::PermissionMode;
use oclank_core::redact::{Redactor, WITHHELD_MESSAGE};
use oclank_core::session::{Ending, EventSink, RunCompletion, SessionError};
use oclank_tui::App;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::launch::{self, LaunchError};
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

/// Runs the interactive session and returns its exit code.
pub(crate) fn main() -> ExitCode {
    // As in `exec`: every key read joins this redactor, and a failure is
    // screened with what was known when it happened.
    let mut redactor = Redactor::new();
    let known = Arc::new(OnceLock::new());
    install_panic_hook(Arc::clone(&known));
    match run(&mut redactor, &known) {
        Ok(RunCompletion::Completed(_)) => ExitCode::SUCCESS,
        Ok(RunCompletion::NeedsReopen(session)) => {
            match io::stderr()
                .lock()
                .write_all(report::needs_reopen_line(session, &redactor).as_bytes())
            {
                Ok(()) => ExitCode::from(report::NEEDS_REOPEN),
                Err(error) => {
                    report::failure(&error, false, &redactor);
                    ExitCode::FAILURE
                }
            }
        }
        Err(error) => {
            let unscreenable =
                matches!(&error, InteractiveError::Launch(launch) if launch.unscreenable());
            report::failure(&error, unscreenable, &redactor);
            ExitCode::FAILURE
        }
    }
}

/// Installs, for the rest of the process and every thread, the hook that
/// restores the terminal on a panic and then writes one line: the panic's
/// location and message, screened whole by `known` once it holds the
/// session's known values, and `[!]` alone before, since a panic while a key
/// is being read could quote it. No earlier hook runs and no backtrace is
/// printed.
fn install_panic_hook(known: Arc<OnceLock<Redactor>>) {
    panic::set_hook(Box::new(move |info| {
        oclank_tui::restore();
        let location = info
            .location()
            .map_or_else(String::new, ToString::to_string);
        let message = info.payload_as_str().unwrap_or("a panic without a message");
        let line = panic_line(known.get(), &location, message);
        #[cfg(all(test, unix))]
        process_tests::before_diagnostic(&location);
        // Best effort: nothing is left to report a failed write to.
        let _ = io::stderr().lock().write_all(line.as_bytes());
    }));
}

/// The one line a panic writes, screened by `known` when there is one.
fn panic_line(known: Option<&Redactor>, location: &str, message: &str) -> String {
    known.map_or_else(
        || format!("{WITHHELD_MESSAGE}\n"),
        |redactor| redactor.screen_line(&format!("oclank: panicked at {location}: {message}")),
    )
}

fn run(
    redactor: &mut Redactor,
    known: &OnceLock<Redactor>,
) -> Result<RunCompletion, InteractiveError> {
    let connection = launch::connection(None, redactor)?;
    #[cfg(all(test, unix))]
    process_tests::at(process_tests::Point::Unpublished);
    // No key is read after this, so the hook's copy holds every one.
    let _ = known.set(redactor.clone());
    #[cfg(all(test, unix))]
    process_tests::at(process_tests::Point::Published);
    let mut app = App::new(Arc::clone(&connection.redactor)).with_models(connection.models.names());
    let (sink, events) = std_mpsc::channel();
    // The interface may be gone when an event comes; the record holds it.
    let events_sink: EventSink = Box::new(move |event| {
        #[cfg(all(test, unix))]
        process_tests::on_event(&event);
        let _ = sink.send(event);
    });
    let started = launch::start(
        connection,
        PermissionMode::Ask,
        events_sink,
        launch::Interaction::Terminal,
    )?;
    app = app.with_mode_cap(started.max_mode);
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
    // A closed channel ends an interactive session as a quit, so an
    // interface that failed still leaves a clean shutdown behind it.
    drop(sender);
    let ended = engine.join().map_err(|_| InteractiveError::Engine)?;
    shown.map_err(InteractiveError::Terminal)?;
    ended.map_err(InteractiveError::Session)
}

#[cfg(test)]
mod tests {
    use oclank_core::redact::Redactor;

    use super::panic_line;

    #[test]
    fn a_panic_is_one_screened_line_once_the_known_values_are_held() {
        assert_eq!(panic_line(None, "src/a.rs:1:2", "boom"), "[!]\n");
        let mut known = Redactor::new();
        assert_eq!(known.add_known_value("abcdefgh-1234"), Ok(()));
        assert_eq!(
            panic_line(Some(&known), "src/a.rs:1:2", "saw abcdefgh-1234"),
            "oclank: panicked at src/a.rs:1:2: saw [REDACTED:credential]\n"
        );
        let mut colliding = Redactor::new();
        assert_eq!(colliding.add_known_value("panicked"), Ok(()));
        assert_eq!(
            panic_line(Some(&colliding), "src/a.rs:1:2", "boom"),
            "oclank: [REDACTED:credential] at src/a.rs:1:2: boom\n"
        );
    }
}

#[cfg(test)]
#[cfg(unix)]
mod process_tests;
