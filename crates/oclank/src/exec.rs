//! `oclank exec`: one session without the interface. The prompt is the
//! argument or the first line of standard input, and every later line of
//! standard input is queued input. With `--json` every record is printed as
//! the session file holds it, `--stream` adding the transient events;
//! otherwise the answers stream as text. The exit code says how the last
//! turn ended.

use std::env;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oclank_core::frontend::{Command, Event, EventKind, Submission};
use oclank_core::provider::{Limits, SystemBlock};
use oclank_core::record::{
    Bindings, Budgets, ConfigSource, InputSource, Layout, NewSession, PermissionMode, Policy,
    RecordBody, SandboxKind, SandboxState, SessionId, TurnEnd, WriteError, Writer,
};
use oclank_core::redact::{Redactor, WITHHELD_MESSAGE};
use oclank_core::session::{Ending, EventSink, Pause, Registry, Session, SessionError, Setup};
use tokio::sync::mpsc::{self, Sender};
use tokio_util::sync::CancellationToken;

use crate::config::{self, ConfigError, ModelRefError};
use crate::connect::{self, ConnectError, Connection};
use crate::keys::{self, KeyStore};
use crate::paths;
use crate::store::FileSystem;

/// The exit codes of headless mode.
const ERROR: u8 = 1;
const BUDGET: u8 = 4;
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
}

/// Why `exec` could not run its session.
#[derive(Debug, thiserror::Error)]
enum ExecError {
    #[error("no data directory: set OCLANK_DATA_DIR")]
    NoDataDir,
    #[error("no configuration directory: set OCLANK_CONFIG_DIR")]
    NoConfigDir,
    #[error("no configuration at {}", .0.display())]
    NotConfigured(PathBuf),
    #[error("no model chosen: set `model` in {}, or pass --model", .0.display())]
    NoModel(PathBuf),
    #[error("--model: {0}")]
    ModelArg(ModelRefError),
    #[error(
        "the working directory's path holds a key or a credential's shape, and a session records it as it is; run from another directory"
    )]
    KeyInPath,
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error("no prompt: give one, or pipe it on standard input")]
    NoPrompt,
    #[error("the working directory: {0}")]
    WorkingDir(io::Error),
    #[error("starting the runtime: {0}")]
    Runtime(io::Error),
    #[error("reading standard input: {0}")]
    Stdin(io::Error),
    #[error("listening for Ctrl-C: {0}")]
    Signal(io::Error),
    #[error("writing the output: {0}")]
    Output(io::Error),
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// Runs `exec` and returns its exit code.
pub(crate) fn main(args: &Args) -> ExitCode {
    // Every key read, and every value refused as one, joins this redactor,
    // so a failure is screened with what was known when it happened.
    let mut redactor = Redactor::new();
    match run(args, &mut redactor) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            // A value that could not be held stops the command with nothing
            // that could quote it; and printing is best effort, since stderr
            // may be closed and the code says it anyway.
            let line = match error {
                ExecError::Connect(ConnectError::Redact(_)) => format!("{WITHHELD_MESSAGE}\n"),
                error => redactor.screen_line(&format!("oclank: {error}")),
            };
            let _ = io::stderr().lock().write_all(line.as_bytes());
            ExitCode::from(ERROR)
        }
    }
}

fn run(args: &Args, redactor: &mut Redactor) -> Result<u8, ExecError> {
    let piped = !io::stdin().is_terminal();
    if args.prompt.is_none() && !piped {
        return Err(ExecError::NoPrompt);
    }
    let connection = connection(args.model.as_deref(), redactor)?;
    let output = Output::default();
    let lines = Arc::clone(&connection.redactor);
    let session = start(
        connection,
        printer(args.json, args.stream, output.clone(), lines),
    )?;
    // The interrupt listener runs on the worker, so a session that never
    // yields cannot keep Ctrl-C from being seen.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(ExecError::Runtime)?;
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
    let last = runtime.block_on(session.run(commands, Ending::Exec, quit))?;
    if interrupted.load(Ordering::SeqCst) {
        // The reader may still wait on input nobody will send.
        return Ok(CANCELLED);
    }
    if let Some(reader) = reader {
        reader
            .join()
            .map_err(|_| ExecError::Stdin(io::Error::other("the reader stopped")))?
            .map_err(ExecError::Stdin)?;
    }
    if let Some(error) = output.first_failure() {
        return Err(ExecError::Output(error));
    }
    match last {
        Some(TurnEnd::Completed) => Ok(0),
        Some(TurnEnd::Budget) => Ok(BUDGET),
        Some(TurnEnd::Cancelled) => Ok(CANCELLED),
        Some(TurnEnd::Error | TurnEnd::MaxSteps | TurnEnd::Interrupted) => Ok(ERROR),
        None => Err(ExecError::NoPrompt),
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

/// The connection to the model `flag` names, or else `OCLANK_MODEL`, or
/// else the configuration. The built-in echo is chosen without reading the
/// configuration at all.
fn connection(flag: Option<&str>, redactor: &mut Redactor) -> Result<Connection, ExecError> {
    let chosen = match flag {
        Some(text) => Some(config::parse_model_ref(text).map_err(ExecError::ModelArg)?),
        None => config::model_variable()?,
    };
    if let Some(model) = chosen.as_ref().filter(|model| connect::is_echo(model)) {
        return Ok(connect::echo(model)?);
    }
    let dir = paths::config_dir().ok_or(ExecError::NoConfigDir)?;
    let file = dir.join(config::FILE);
    let mut config =
        config::load(&dir, chosen)?.ok_or_else(|| ExecError::NotConfigured(file.clone()))?;
    let model = config.model.take().ok_or(ExecError::NoModel(file))?;
    if connect::is_echo(&model) {
        return Ok(connect::echo(&model)?);
    }
    let variable = |name: &str| env::var_os(name);
    let keychain = keys::os_keychain();
    let keys = KeyStore::new(keychain.as_ref(), &dir, &variable);
    Ok(connect::connect(&model, config, &keys, redactor)?)
}

/// A new session in the data directory, on `connection`'s model.
fn start(connection: Connection, events: EventSink) -> Result<Session, ExecError> {
    let data = paths::data_dir().ok_or(ExecError::NoDataDir)?;
    let worktree = env::current_dir()
        .map_err(ExecError::WorkingDir)?
        .to_string_lossy()
        .into_owned();
    // The record's identity fields are written as they are, so a path that
    // holds a key, or a credential's shape, starts no session.
    if connection.redactor.finds_credential(&worktree) {
        return Err(ExecError::KeyInPath);
    }
    let id = SessionId::generate();
    let layout = Layout::new(data.join("sessions").join(id.to_string()));
    let new = NewSession {
        id,
        repository: worktree.clone(),
        worktree,
        branch: None,
        parent: None,
    };
    let redactor = Arc::clone(&connection.redactor);
    let writer = Writer::create(Arc::new(FileSystem), redactor, layout, new)?;
    Ok(Session::start(writer, setup(connection), events)?)
}

fn setup(connection: Connection) -> Setup {
    let model = connection.binding;
    Setup {
        policy: Policy {
            mode: PermissionMode::Ask,
            rules: Vec::new(),
            deny_rules: Vec::new(),
            protected_paths: Vec::new(),
            sandbox: SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: Some("this build does not probe the sandbox".to_owned()),
            },
            no_sandbox_flag: false,
            source: ConfigSource::Initial,
            from_answer: None,
            declined: None,
        },
        bindings: Bindings {
            planner: model.clone(),
            implementer: model.clone(),
            reviewer: model.clone(),
            session_model: model,
            budgets: Budgets {
                session_usd: None,
                task_usd: None,
            },
            style: "default".to_owned(),
            source: ConfigSource::Initial,
        },
        provider: connection.provider,
        prices: connection.prices,
        system: Vec::<SystemBlock>::new(),
        limits: Limits {
            max_output_tokens: connection.max_output,
            idle_timeout: Duration::from_secs(120),
            total_timeout: Duration::from_secs(600),
        },
        max_steps: 32,
        tools: Registry::default(),
        pause: Arc::new(Clock),
    }
}

/// Waits on the runtime's clock.
struct Clock;

impl Pause for Clock {
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(tokio::time::sleep(duration))
    }

    /// From the clock's nanoseconds: spreading retries needs no stronger
    /// randomness.
    fn jitter(&self) -> f64 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.subsec_nanos());
        f64::from(nanos % 2001) / 1000.0 - 1.0
    }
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
            _ => Ok(()),
        },
        EventKind::ReasoningDelta { .. } | EventKind::Meter(_) => Ok(()),
    }
}
