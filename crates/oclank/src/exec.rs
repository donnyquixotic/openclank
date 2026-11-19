//! `oclank exec`: one task without the interface, in a new session or, with
//! `--continue`, the newest one of this directory. The prompt is the
//! argument; piped standard input is read to its end and attached to it, or
//! is the prompt when there is no argument. With `--json` every record is
//! printed as the session file holds it, `--stream` adding the transient
//! events; otherwise the answer streams as text. Anything that would ask is
//! refused, since nobody can answer, and the exit code says so.

use std::collections::HashSet;
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use oclank_core::frontend::{Command, Event, EventKind, Submission};
use oclank_core::record::{InputSource, RecordBody};
use oclank_core::redact::Redactor;
use oclank_core::session::{Ending, EventSink, SessionError};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::launch::{self, LaunchError, Mode, Opening};
use crate::report;

mod finish;

/// Headless mode's exit code for a failure, and for a turn that ended at
/// its step limit or was interrupted.
const ERROR: u8 = 1;

/// Headless mode's exit code when the task needed an approval, which a
/// headless run refuses.
const REFUSED: u8 = 3;

/// What `exec` says when a resumed session sets input queued before it ended
/// aside.
const SET_ASIDE: &str =
    "oclank: input queued before the session ended was set aside and does not run";

/// Headless mode's exit code when the turn was cancelled, as a shell
/// reports an interrupt.
const CANCELLED: u8 = 130;

/// Runs a prompt without the interface and prints what happens.
#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The prompt; piped standard input is attached to it, or is the prompt
    /// when this is absent.
    prompt: Option<String>,
    /// Continues the newest session of this directory.
    #[arg(long = "continue")]
    continue_session: bool,
    /// Print every record as a JSON line, exactly as the session file holds
    /// it.
    #[arg(long)]
    json: bool,
    /// With --json, also print text, reasoning and spending as they stream.
    #[arg(long, requires = "json")]
    stream: bool,
    /// The model, as endpoint/model; it wins over the model variable and the
    /// configured model.
    #[arg(long, value_name = "ENDPOINT/MODEL")]
    model: Option<String>,
    /// How calls are decided, over the configured `mode`: in `ask`, the
    /// default, anything that would ask is refused, since nobody can answer
    /// here, and the exit code is 3; `auto-edit` also allows edits.
    #[arg(long, value_enum)]
    mode: Option<Mode>,
}

/// Why `exec` could not run its session.
#[derive(Debug, thiserror::Error)]
enum ExecError {
    #[error(transparent)]
    Launch(#[from] LaunchError),
    #[error("no prompt: give one, or pipe it on standard input")]
    NoPrompt,
    #[error("starting the runtime: {0}")]
    Runtime(io::Error),
    #[error("reading standard input: {0}")]
    Stdin(io::Error),
    #[error("listening for Ctrl-C: {0}")]
    Signal(io::Error),
    #[error("writing the output: {0}")]
    Output(io::Error),
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// Runs `exec` and returns its exit code.
pub(crate) fn main(args: &Args) -> ExitCode {
    // Every key read joins this redactor, so a failure is redacted with what
    // was known when it happened.
    let mut redactor = Redactor::new();
    match run(args, &mut redactor) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            report::failure(&error, &redactor);
            ExitCode::from(ERROR)
        }
    }
}

fn run(args: &Args, redactor: &mut Redactor) -> Result<u8, ExecError> {
    let piped = if io::stdin().is_terminal() {
        None
    } else {
        let mut text = String::new();
        io::stdin()
            .lock()
            .read_to_string(&mut text)
            .map_err(ExecError::Stdin)?;
        Some(text)
    };
    let (text, source) = prompt(args.prompt.as_deref(), piped).ok_or(ExecError::NoPrompt)?;
    let opening = if args.continue_session {
        Opening::Continue
    } else {
        Opening::New
    };
    let place = launch::place(opening)?;
    let connection = launch::connection_at(&place, args.model.as_deref(), redactor)?;
    let mode = launch::mode(args.mode, connection.mode)?;
    let output = Output::default();
    let lines = Arc::clone(&connection.redactor);
    let started = launch::start(
        place,
        connection,
        mode,
        printer(args.json, args.stream, output.clone(), lines),
        launch::Interaction::Headless,
    )?;
    // The interrupt listener runs on the worker, so a session that never
    // yields cannot keep Ctrl-C from being seen.
    let runtime = launch::runtime().map_err(ExecError::Runtime)?;
    let (sender, commands) = mpsc::channel(1);
    // A fresh channel has room, and its receiver lives until the session
    // ends; dropping the sender ends the input.
    let _ = sender.try_send(Command::Submit(Submission { text, source }));
    drop(sender);
    let quit = CancellationToken::new();
    let interrupted = Arc::new(AtomicBool::new(false));
    let interrupt = {
        let _context = runtime.enter();
        interrupt().map_err(ExecError::Signal)?
    };
    let (signal, flag) = (quit.clone(), Arc::clone(&interrupted));
    runtime.spawn(async move {
        if interrupt.await {
            flag.store(true, Ordering::SeqCst);
            signal.cancel();
        }
    });
    let completion = runtime.block_on(started.session.run(commands, Ending::Exec, quit));
    finish::run(completion, interrupted.load(Ordering::SeqCst), &output)
}

/// The task's text and where it came from: the argument, with piped input
/// attached after a blank line, or the piped input alone; `None` when
/// neither holds anything.
fn prompt(argument: Option<&str>, piped: Option<String>) -> Option<(String, InputSource)> {
    let piped = piped.filter(|text| !text.trim().is_empty());
    match (argument, piped) {
        (Some(argument), Some(piped)) => {
            Some((format!("{argument}\n\n{piped}"), InputSource::ExecArg))
        }
        (Some(argument), None) => Some((argument.to_owned(), InputSource::ExecArg)),
        (None, Some(piped)) => Some((piped, InputSource::Stdin)),
        (None, None) => None,
    }
}

/// Resolves to true on Ctrl-C. The handler is installed before this returns,
/// so no interrupt between here and the first poll is lost.
#[cfg(unix)]
fn interrupt() -> io::Result<impl Future<Output = bool> + Send> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupts = signal(SignalKind::interrupt())?;
    Ok(async move { interrupts.recv().await.is_some() })
}

/// Resolves to true on Ctrl-C. The handler is installed before this returns,
/// so no interrupt between here and the first poll is lost.
#[cfg(windows)]
fn interrupt() -> io::Result<impl Future<Output = bool> + Send> {
    let mut interrupts = tokio::signal::windows::ctrl_c()?;
    Ok(async move { interrupts.recv().await.is_some() })
}

/// The first failure to print, kept so `exec` can report it once the
/// session has finished recording, and whether an approval was refused.
#[derive(Clone, Default)]
struct Output {
    failure: Arc<Mutex<Option<io::Error>>>,
    refused: Arc<AtomicBool>,
}

impl Output {
    /// Whether the session asked for an approval, which a headless run
    /// refuses.
    fn refused(&self) -> bool {
        self.refused.load(Ordering::SeqCst)
    }

    fn fail(&self, error: io::Error) {
        if let Ok(mut failure) = self.failure.lock() {
            failure.get_or_insert(error);
        }
    }

    fn first_failure(&self) -> Option<io::Error> {
        self.failure.lock().ok()?.take()
    }
}

/// Prints what the session emits: every record, and the transient events
/// with `stream`, as JSON lines, exactly as the session file holds them;
/// otherwise the answers as text and the errors on standard error, each
/// error line redacted by `redactor`, the session's, and nothing of a
/// delegated agent's, whose answer the session's model gets. Either way,
/// input a
/// resumed session sets aside is said on standard error, since there is no
/// input box to give it back to.
fn printer(json: bool, stream: bool, output: Output, redactor: Arc<Redactor>) -> EventSink {
    // The delegated agents' sessions, whose text isn't the answer.
    let mut agents = HashSet::new();
    Box::new(move |event: Event| {
        if let EventKind::Record(appended) = &event.kind {
            match &appended.record.body {
                RecordBody::ApprovalRequested(_) => output.refused.store(true, Ordering::SeqCst),
                RecordBody::Delegated(delegated) => {
                    agents.insert(delegated.child);
                }
                _ => {}
            }
        }
        if !json && agents.contains(&event.session) {
            return;
        }
        // The screen is a view of the session file: a failed print stops no
        // record, and `exec` reports it once the session ends.
        let printed = if let EventKind::Record(appended) = &event.kind
            && matches!(appended.record.body, RecordBody::InputReturned(_))
        {
            writeln!(io::stderr().lock(), "{SET_ASIDE}").and_then(|()| {
                if json {
                    print_json(&event, stream)
                } else {
                    Ok(())
                }
            })
        } else if json {
            print_json(&event, stream)
        } else {
            print_text(&event, &redactor)
        };
        if let Err(error) = printed {
            output.fail(error);
        }
    })
}

fn print_json(event: &Event, stream: bool) -> io::Result<()> {
    if !event.is_record() && !stream {
        return Ok(());
    }
    let line = event.json_line().map_err(io::Error::other)?;
    writeln!(io::stdout().lock(), "{line}")
}

fn print_text(event: &Event, redactor: &Redactor) -> io::Result<()> {
    let error_line = |message: &str| {
        let line = format!("{}\n", redactor.redact(&format!("oclank: {message}")));
        io::stderr().lock().write_all(line.as_bytes())
    };
    match &event.kind {
        EventKind::TextDelta { text, .. } => {
            let mut out = io::stdout().lock();
            out.write_all(text.as_bytes())?;
            out.flush()
        }
        EventKind::Record(appended) => match &appended.record.body {
            RecordBody::TurnFinished(_) => writeln!(io::stdout().lock()),
            RecordBody::Error(error) => error_line(&error.message),
            RecordBody::RequestOutcome(outcome) => match &outcome.error {
                Some(error) => error_line(&error.message),
                None => Ok(()),
            },
            RecordBody::Header(_)
            | RecordBody::Repair(_)
            | RecordBody::Resumed
            | RecordBody::Shutdown(_)
            | RecordBody::Mode(_)
            | RecordBody::Model(_)
            | RecordBody::TurnStarted(_)
            | RecordBody::UserInput(_)
            | RecordBody::InputReturned(_)
            | RecordBody::SkillLoaded(_)
            | RecordBody::FileAttached(_)
            | RecordBody::ImageAttached(_)
            | RecordBody::Compacted(_)
            | RecordBody::FileBefore(_)
            | RecordBody::TurnFiles(_)
            | RecordBody::Undone(_)
            | RecordBody::Delegated(_)
            | RecordBody::ChildOf(_)
            | RecordBody::CommandStarted(_)
            | RecordBody::CommandRan(_)
            | RecordBody::RequestStarted(_)
            | RecordBody::ModelOutput(_)
            | RecordBody::ToolCall(_)
            | RecordBody::ApprovalRequested(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ToolOutcome(_) => Ok(()),
        },
        EventKind::ReasoningDelta { .. }
        | EventKind::Meter(_)
        | EventKind::Context(_)
        | EventKind::Change { .. }
        | EventKind::Permissions(_)
        | EventKind::UndoAsks { .. }
        | EventKind::Diff(_) => Ok(()),
    }
}
