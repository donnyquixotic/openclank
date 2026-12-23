//! `openclank exec`: one task without the interface, in a new session or, with
//! `--continue`, the one of this directory used last. The prompt is the
//! argument; piped standard input is read to its end and attached to it, or
//! is the prompt when there is no argument. With `--json` every record is
//! printed as the session file holds it, with a line in auto that says where
//! commands run, and `--stream` adds the transient events; otherwise the
//! answer streams as text, and standard error shows the errors and what the
//! configured view shows of the rest. Anything that would ask is refused,
//! since nobody can answer, and the run goes on; the exit code says whether
//! it completed.

use std::collections::HashSet;
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use openclank_core::frontend::{Command, Event, EventKind, Submission, View, sandbox_off};
use openclank_core::permissions::ModeChoice;
use openclank_core::provider::ModelRef;
use openclank_core::record::{Goal, GoalStop, InputSource, Money, PermissionMode, RecordBody};
use openclank_core::redact::Redactor;
use openclank_core::session::{Ending, EventSink, SessionError};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::launch::{self, LaunchError, Mode, Opening};
use crate::report;
use openclank_tui::{McpStart, Price};
use text::{Terminals, Text};

mod finish;
mod text;

/// Headless mode's exit code for a failure, and for a turn that was
/// interrupted.
const ERROR: u8 = 1;

/// What `exec` says when a resumed session sets input queued before it ended
/// aside.
const SET_ASIDE: &str =
    "openclank: input queued before the session ended was set aside and does not run";

/// Headless mode's exit code when the turn was cancelled, as a shell
/// reports an interrupt.
const CANCELLED: u8 = 130;

/// Headless mode's exit code when SIGTERM stopped the run, as a shell
/// reports one.
#[cfg(unix)]
const TERMINATED: u8 = 143;

/// Runs a prompt without the interface and prints what happens.
#[derive(Debug, clap::Args)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is an independent command-line flag"
)]
pub(crate) struct Args {
    /// The prompt; piped standard input is attached to it, or is the prompt
    /// when this is absent.
    prompt: Option<String>,
    /// Continues the session of this directory used last.
    #[arg(long = "continue")]
    continue_session: bool,
    /// Print every record as a JSON line, exactly as the session file holds
    /// it, and in auto one more that says whether commands run in the
    /// sandbox.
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
    /// here; `allow` also allows edits.
    #[arg(long, value_enum)]
    mode: Option<Mode>,
    /// In auto mode, runs commands as you, without the sandbox; in another
    /// mode, changes nothing.
    #[arg(long)]
    no_sandbox: bool,
    /// Sends no further request once the run's spending, its agents'
    /// included, reaches this many dollars; replies already on their way
    /// can take it past.
    #[arg(long, value_name = "USD", value_parser = above_zero)]
    max_budget_usd: Option<Money>,
}

/// A dollar amount above zero.
fn above_zero(text: &str) -> Result<Money, String> {
    text.parse()
        .ok()
        .filter(|usd| *usd > Money::ZERO)
        .ok_or_else(|| "give a dollar amount above zero, such as 5.00".to_owned())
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
    #[error("listening for Ctrl+C and SIGTERM: {0}")]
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

/// How long standard input is read before exec says it's waiting for it.
const QUIET_INPUT: Duration = Duration::from_secs(3);

/// Standard input, read to its end; once [`QUIET_INPUT`] has passed with
/// it still open, standard error says the task is being read from it, so
/// an input nothing closes doesn't wait unexplained.
fn piped() -> io::Result<String> {
    let (done, read) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        let result = io::stdin().lock().read_to_string(&mut text).map(|_| text);
        let _ = done.send(result);
    });
    if let Ok(result) = read.recv_timeout(QUIET_INPUT) {
        return result;
    }
    let _ = writeln!(
        io::stderr().lock(),
        "openclank: reading the task from standard input until it ends"
    );
    read.recv()
        .unwrap_or_else(|_| Err(io::ErrorKind::BrokenPipe.into()))
}

fn run(args: &Args, redactor: &mut Redactor) -> Result<u8, ExecError> {
    let piped = if io::stdin().is_terminal() {
        None
    } else {
        Some(piped().map_err(ExecError::Stdin)?)
    };
    let (text, source) = prompt(args.prompt.as_deref(), piped).ok_or(ExecError::NoPrompt)?;
    let opening = if args.continue_session {
        Opening::Continue
    } else {
        Opening::New
    };
    let place = launch::place(opening)?;
    let connection = launch::connection_at(&place, args.model.as_deref(), redactor)?;
    let choice = launch::mode(args.mode, connection.mode, args.no_sandbox);
    let output = Output::default();
    let lines = Arc::clone(&connection.redactor);
    let view = connection.view;
    let unpriced = args
        .max_budget_usd
        .map(|usd| (usd, connection.models.prices()));
    // The signal listener runs on the worker, so a session that never
    // yields cannot keep a stop signal from being seen, and listens before
    // the start, so a stop while MCP servers start still stops them.
    let runtime = launch::runtime().map_err(ExecError::Runtime)?;
    let (sender, commands) = mpsc::channel(1);
    // A fresh channel has room, and its receiver lives until the session
    // ends; dropping the sender ends the input.
    let command = match text.strip_prefix("/goal ") {
        Some(condition) => Command::SetGoal(Submission {
            text: condition.trim().to_owned(),
            source,
        }),
        None => Command::Submit(Submission { text, source }),
    };
    let _ = sender.try_send(command);
    drop(sender);
    let quit = CancellationToken::new();
    let stopped = Arc::new(OnceLock::new());
    let stop = {
        let _context = runtime.enter();
        stop().map_err(ExecError::Signal)?
    };
    let (signal, code) = (quit.clone(), Arc::clone(&stopped));
    runtime.spawn(async move {
        let _ = code.set(stop.await);
        signal.cancel();
    });
    let started = launch::start(
        place,
        connection,
        choice,
        printer(args, view, output.clone(), lines, unpriced),
        // A script never takes a session from the terminal it's open in.
        launch::IfHeld::Copy,
        &quit,
        &mut None,
    )?;
    if args.json && choice.mode() == PermissionMode::Auto {
        let runs = Event {
            session: started.session.id(),
            kind: EventKind::AutoRuns(started.auto),
        };
        if let Err(error) = print_json(&runs, true) {
            output.fail(error);
        }
    }
    if choice == ModeChoice::AutoWithoutSandbox {
        let off = sandbox_off(started.start.wide_folder);
        writeln!(io::stderr().lock(), "{off}").map_err(ExecError::Output)?;
    }
    say_unstarted(&started.start.mcp, redactor).map_err(ExecError::Output)?;
    if let Some(note) = &started.start.model_note {
        writeln!(
            io::stderr().lock(),
            "openclank: `{}` {note}",
            started.start.model
        )
        .map_err(ExecError::Output)?;
    }
    if let Some(copied) = &started.start.copied {
        writeln!(io::stderr().lock(), "openclank: {copied}").map_err(ExecError::Output)?;
    }
    let session = started.session.with_spend_limit(args.max_budget_usd);
    let completion = runtime.block_on(session.run(commands, Ending::Exec, quit));
    finish::run(completion, stopped.get().copied(), &output)
}

/// Says which MCP servers didn't start and why, so a script that needs one
/// learns of it; a terminal session lists them in `/mcp` instead.
fn say_unstarted(servers: &[(String, McpStart)], redactor: &Redactor) -> io::Result<()> {
    let unstarted: Vec<String> = servers
        .iter()
        .filter_map(|(name, start)| match start {
            McpStart::Failed(why) => Some(format!("MCP server `{name}` didn't start: {why}")),
            McpStart::Started(_) | McpStart::NotHere => None,
        })
        .collect();
    launch::left_out(&unstarted, redactor, &mut None)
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

/// Resolves to the exit code of the first stop signal: Ctrl-C's, or
/// SIGTERM's. SIGHUP is left alone, so `nohup` keeps a run going. The
/// handlers are installed before this returns, so no signal between here
/// and the first poll is lost.
#[cfg(unix)]
fn stop() -> io::Result<impl Future<Output = u8> + Send> {
    use std::task::Poll;
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupts = signal(SignalKind::interrupt())?;
    let mut terminations = signal(SignalKind::terminate())?;
    Ok(std::future::poll_fn(move |context| {
        if interrupts.poll_recv(context).is_ready() {
            Poll::Ready(CANCELLED)
        } else if terminations.poll_recv(context).is_ready() {
            Poll::Ready(TERMINATED)
        } else {
            Poll::Pending
        }
    }))
}

/// Resolves to Ctrl-C's exit code on Ctrl-C or Ctrl-Break. The handlers
/// are installed before this returns, so no interrupt between here and the
/// first poll is lost.
#[cfg(windows)]
fn stop() -> io::Result<impl Future<Output = u8> + Send> {
    use std::task::Poll;
    use tokio::signal::windows::{ctrl_break, ctrl_c};
    let mut interrupts = ctrl_c()?;
    let mut breaks = ctrl_break()?;
    Ok(std::future::poll_fn(move |context| {
        if interrupts.poll_recv(context).is_ready() || breaks.poll_recv(context).is_ready() {
            Poll::Ready(CANCELLED)
        } else {
            Poll::Pending
        }
    }))
}

/// The first failure to print, kept so `exec` can report it once the
/// session has finished recording, and how a goal it ran ended, which its
/// exit code follows.
#[derive(Clone, Default)]
struct Output {
    failure: Arc<Mutex<Option<io::Error>>>,
    goal: Arc<Mutex<GoalRun>>,
}

/// Where the session's goal stands, as its records say.
#[derive(Clone, Debug, Default)]
enum GoalRun {
    #[default]
    NotSet,
    Running,
    Stopped(GoalStop),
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

    /// Notes what `goal`, a record of the session's own, says of its goal.
    fn goal(&self, goal: &Goal) {
        if let Ok(mut last) = self.goal.lock() {
            match goal {
                Goal::Set { .. } => *last = GoalRun::Running,
                Goal::Stopped { why } => *last = GoalRun::Stopped(why.clone()),
                Goal::Verdict { .. } => {}
            }
        }
    }

    /// Where the session's goal stands.
    fn goal_run(&self) -> GoalRun {
        self.goal.lock().map_or(GoalRun::NotSet, |run| run.clone())
    }
}

/// Prints what the session emits: every record, and the transient events
/// with `--stream`, as JSON lines, exactly as the session file holds them;
/// otherwise the answers as text, and on standard error the errors, each
/// line redacted by `redactor`, the session's, and what `view` shows, but
/// nothing of a delegated agent's, whose answer the session's model gets.
/// Either way, input a resumed session sets aside is said on standard
/// error, since there is no input box to give it back to, and so is each
/// model with no price that a run with a spending limit, `unpriced`, uses.
fn printer(
    args: &Args,
    view: View,
    output: Output,
    redactor: Arc<Redactor>,
    unpriced: Option<(Money, impl Fn(&ModelRef) -> Price + Send + 'static)>,
) -> EventSink {
    let (json, stream) = (args.json, args.stream);
    let mut said_unpriced = HashSet::new();
    // The delegated agents' sessions, whose text isn't the answer.
    let mut agents = HashSet::new();
    let mut text = Text::new(
        view,
        Terminals {
            out: io::stdout().is_terminal(),
            err: io::stderr().is_terminal(),
        },
    );
    Box::new(move |event: Event| {
        if let EventKind::Record(appended) = &event.kind
            && let RecordBody::Delegated(delegated) = &appended.record.body
        {
            agents.insert(delegated.child);
        }
        if let (Some((usd, price)), EventKind::Record(appended)) = (&unpriced, &event.kind)
            && let RecordBody::RequestStarted(started) = &appended.record.body
            && let Ok(model) = format!("{}/{}", started.endpoint, started.model).parse()
            && price(&model) == Price::Unknown
            && said_unpriced.insert(model.to_string())
        {
            let line = format!("{model} has no price, so the ${usd} limit can't count it");
            if let Err(error) = writeln!(
                io::stderr().lock(),
                "openclank: {line}; add one under [[models]]"
            ) {
                output.fail(error);
            }
        }
        if agents.contains(&event.session) {
            if !json {
                return;
            }
        } else if let EventKind::Record(appended) = &event.kind
            && let RecordBody::Goal(goal) = &appended.record.body
        {
            output.goal(goal);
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
            text.print(
                &event,
                &redactor,
                &mut io::stdout().lock(),
                &mut io::stderr().lock(),
            )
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
