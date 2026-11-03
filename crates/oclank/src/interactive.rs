//! `oclank` at a terminal: one session in the inline interface, on the
//! configured model. The engine runs on its own thread and the interface on
//! this one; the session ends when the user quits or the interface stops,
//! and what went wrong is said once the terminal is restored.

use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::{Arc, mpsc as std_mpsc};
use std::thread;

use oclank_core::frontend::Command;
use oclank_core::redact::{Redactor, WITHHELD_MESSAGE};
use oclank_core::session::{Ending, EventSink, SessionError};
use oclank_tui::App;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::connect::ConnectError;
use crate::launch::{self, LaunchError};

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
    match run(&mut redactor) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let line = match error {
                InteractiveError::Launch(LaunchError::Connect(ConnectError::Redact(_))) => {
                    format!("{WITHHELD_MESSAGE}\n")
                }
                error => redactor.screen_line(&format!("oclank: {error}")),
            };
            // Best effort: stderr may be closed, and the code says it anyway.
            let _ = io::stderr().lock().write_all(line.as_bytes());
            ExitCode::FAILURE
        }
    }
}

fn run(redactor: &mut Redactor) -> Result<(), InteractiveError> {
    let connection = launch::connection(None, redactor)?;
    let mut app = App::new(Arc::clone(&connection.redactor));
    let (sink, events) = std_mpsc::channel();
    // The interface may be gone when an event comes; the record holds it.
    let events_sink: EventSink = Box::new(move |event| {
        let _ = sink.send(event);
    });
    let session = launch::start(connection, events_sink)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(InteractiveError::Runtime)?;
    let (sender, commands) = mpsc::channel(64);
    let engine = thread::spawn(move || {
        runtime.block_on(session.run(commands, Ending::Interactive, CancellationToken::new()))
    });
    let mut send = |command: Command| {
        // A session that stopped takes no more commands; its events say so.
        let _ = sender.blocking_send(command);
    };
    let shown = oclank_tui::run(&mut app, &events, &mut send);
    // A closed channel ends an interactive session as a quit, so an
    // interface that failed still leaves a clean shutdown behind it.
    drop(sender);
    let ended = engine.join().map_err(|_| InteractiveError::Engine)?;
    shown.map_err(InteractiveError::Terminal)?;
    ended?;
    Ok(())
}
