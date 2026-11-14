//! `oclank exec`: one session without the interface. The prompt is the
//! argument or the first line of standard input, and every later line of
//! standard input is queued input. With `--json` every record is printed as
//! the session file holds it, `--stream` adding the transient events;
//! otherwise the answers stream as text. The exit code says how the last
//! turn ended.

use std::io::{self, BufRead, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use oclank_core::frontend::{Command, Event, EventKind, Submission};
use oclank_core::record::{InputSource, PermissionMode, RecordBody};
use oclank_core::redact::Redactor;
use oclank_core::session::{Ending, EventSink, SessionError};
use tokio::sync::mpsc::{self, Sender};
use tokio_util::sync::CancellationToken;

use crate::launch::{self, LaunchError};
use crate::report;

mod finish;

/// Headless mode's exit code for a failure, and for a turn that ended at
/// its step limit or was interrupted.
const ERROR: u8 = 1;

/// Headless mode's exit code when the budget stopped the turn.
const BUDGET: u8 = 4;

/// Headless mode's exit code when the turn was cancelled, as a shell
/// reports an interrupt.
const CANCELLED: u8 = 130;

/// Runs a prompt without the interface and prints what happens.
#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The prompt; the first line of standard input when absent.
    prompt: Option<String>,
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
    /// How edits are decided: `ask` denies every edit, since nobody can
    /// answer a prompt here; `auto-edit` permits edits within the loaded policy.
    #[arg(long, value_enum, default_value_t = Mode::Ask)]
    mode: Mode,
}

/// The permission modes a headless session can start in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum Mode {
    Ask,
    AutoEdit,
}

impl From<Mode> for PermissionMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Ask => Self::Ask,
            Mode::AutoEdit => Self::AutoEdit,
        }
    }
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

impl ExecError {
    const fn exit_code(&self) -> u8 {
        match self {
            Self::Launch(launch) => launch.exit_code(),
            Self::Session(SessionError::PermissionAcknowledgement(_)) => 2,
            _ => ERROR,
        }
    }
}

/// Runs `exec` and returns its exit code.
pub(crate) fn main(args: &Args) -> ExitCode {
    // Every key read, and every value refused as one, joins this redactor,
    // so a failure is screened with what was known when it happened.
    let mut redactor = Redactor::new();
    match run(args, &mut redactor) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            let unscreenable = matches!(&error, ExecError::Launch(launch) if launch.unscreenable());
            report::failure(&error, unscreenable, &redactor);
            ExitCode::from(error.exit_code())
        }
    }
}

fn run(args: &Args, redactor: &mut Redactor) -> Result<u8, ExecError> {
    let piped = !io::stdin().is_terminal();
    if args.prompt.is_none() && !piped {
        return Err(ExecError::NoPrompt);
    }
    let connection = launch::connection(args.model.as_deref(), redactor)?;
    let output = Output::default();
    let lines = Arc::clone(&connection.redactor);
    let session = launch::start(
        connection,
        args.mode.into(),
        printer(args.json, args.stream, output.clone(), lines),
        launch::Interaction::Headless,
    )?
    .session;
    // The interrupt listener runs on the worker, so a session that never
    // yields cannot keep Ctrl-C from being seen.
    let runtime = launch::runtime().map_err(ExecError::Runtime)?;
    let (sender, commands) = mpsc::channel(64);
    if let Some(prompt) = &args.prompt {
        // A fresh channel has room, and its receiver lives until the session
        // ends.
        let _ = sender.try_send(submission(prompt.clone(), InputSource::ExecArg));
    }
    // The input ends when the last sender goes: with the reader's last line,
    // or now when nothing is piped.
    let reader = if piped {
        Some(thread::spawn(move || read_lines(&sender)))
    } else {
        drop(sender);
        None
    };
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
    let completion = runtime.block_on(session.run(commands, Ending::Exec, quit));
    finish::run(
        completion,
        interrupted.load(Ordering::SeqCst),
        reader,
        &output,
        redactor,
        &mut io::stderr().lock(),
    )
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

/// Sends each non-empty line of standard input until it ends or the session
/// stops listening; a line that cannot be read ends the input with its error.
fn read_lines(sender: &Sender<Command>) -> io::Result<()> {
    for line in io::stdin().lock().lines() {
        let line = line?;
        if !line.trim().is_empty()
            && sender
                .blocking_send(submission(line, InputSource::Stdin))
                .is_err()
        {
            break;
        }
    }
    Ok(())
}

const fn submission(text: String, source: InputSource) -> Command {
    Command::Submit(Submission {
        text,
        attachments: Vec::new(),
        images: Vec::new(),
        source,
    })
}

/// The first failure to print, kept so `exec` can report it once the
/// session has finished recording.
#[derive(Clone, Default)]
struct Output {
    failure: Arc<Mutex<Option<io::Error>>>,
}

impl Output {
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
/// error line screened whole by `redactor`, the session's.
fn printer(json: bool, stream: bool, output: Output, redactor: Arc<Redactor>) -> EventSink {
    Box::new(move |event: Event| {
        // The screen is a view of the session file: a failed print stops no
        // record, and `exec` reports it once the session ends.
        let printed = if json {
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
        let line = redactor.screen_line(&format!("oclank: {message}"));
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
            | RecordBody::SegmentClosed(_)
            | RecordBody::Repair(_)
            | RecordBody::Resumed(_)
            | RecordBody::Shutdown(_)
            | RecordBody::Title(_)
            | RecordBody::Policy(_)
            | RecordBody::Bindings(_)
            | RecordBody::TurnStarted(_)
            | RecordBody::UserInput(_)
            | RecordBody::Command(_)
            | RecordBody::RequestReserved(_)
            | RecordBody::ModelOutput(_)
            | RecordBody::ToolCall(_)
            | RecordBody::PermissionDecided(_)
            | RecordBody::ApprovalRequested(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ProcessStarted(_)
            | RecordBody::ToolOutcome(_)
            | RecordBody::Reconciled(_)
            | RecordBody::Checkpoint(_)
            | RecordBody::UndoIntent(_)
            | RecordBody::UndoOutcome(_)
            | RecordBody::CompactionStarted(_)
            | RecordBody::Compaction(_)
            | RecordBody::CompactionFailed(_) => Ok(()),
        },
        EventKind::Permissions(event) => match event {
            oclank_core::frontend::PermissionEvent::Question { display, .. } => error_line(display),
            oclank_core::frontend::PermissionEvent::Stopped { message } => error_line(message),
            oclank_core::frontend::PermissionEvent::Applied { diagnostics, .. } => {
                for diagnostic in diagnostics {
                    error_line(diagnostic)?;
                }
                Ok(())
            }
            oclank_core::frontend::PermissionEvent::Loading
            | oclank_core::frontend::PermissionEvent::CommandHandled => Ok(()),
        },
        EventKind::ReasoningDelta { .. }
        | EventKind::Meter(_)
        | EventKind::Change { .. }
        | EventKind::ShellPrompt { .. } => Ok(()),
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
pub(crate) fn finish_native_fixture(
    ended: Result<oclank_core::session::RunCompletion, SessionError>,
    redactor: &Redactor,
) -> u8 {
    let reader = thread::spawn(|| {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line).map(|_| ())
    });
    finish::run(
        ended,
        false,
        Some(reader),
        &Output::default(),
        redactor,
        &mut io::stderr().lock(),
    )
    .unwrap()
}
