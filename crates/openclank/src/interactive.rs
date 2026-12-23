//! `openclank` at a terminal: a session in the inline interface, new or
//! resumed. The engine runs on its own thread and the interface on this
//! one; the session ends when the user quits, the interface stops, the
//! terminal hangs up, or SIGINT, SIGTERM or SIGHUP asks the process to
//! end, and what went wrong is said once the terminal is restored. A
//! session picked with `/resume` opens once the current one has ended, and
//! `/setup` asks its questions at the terminal between the session's end
//! and its opening again; the fullscreen view stays up between any others.

use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::mem;
use std::panic;
use std::path::{Path, PathBuf};
use std::process::{self, ExitCode};
use std::sync::{Arc, RwLock, mpsc as std_mpsc};
use std::thread::{self, JoinHandle};

use openclank_core::frontend::{Command, Event};
use openclank_core::record::{Effort, PermissionMode, SessionId, TurnEnd};
use openclank_core::redact::Redactor;
use openclank_core::session::{Ending, EventSink, Session, SessionError};
use openclank_tui::settings::ServersChanged;
use openclank_tui::{App, Next, Questions, Remote, Restore};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::config::shown::project_guidance;
use crate::connect::Connection;
use crate::launch::{self, IfHeld, LaunchError, Mode, Opening, Place, Sandboxing};
use crate::{paths, report, setup};

/// Why the interactive session could not run.
#[derive(Debug, thiserror::Error)]
enum InteractiveError {
    #[error(transparent)]
    Launch(#[from] LaunchError),
    #[error("starting the runtime: {0}")]
    Runtime(io::Error),
    #[error("listening for SIGINT, SIGTERM and SIGHUP: {0}")]
    Signal(io::Error),
    #[error("the terminal: {0}")]
    Terminal(io::Error),
    #[error("the session stopped unexpectedly")]
    Engine,
    #[error("reading the prompts sent earlier: {0}")]
    Prompts(io::Error),
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// The keys the panic hook redacts with, once a session holds them.
type Known = RwLock<Option<Redactor>>;

/// What the command line sets for every session it opens.
#[derive(Clone, Debug)]
pub(crate) struct Flags {
    /// The mode to start in, over the configuration's.
    pub(crate) mode: Option<Mode>,
    /// The model, as `endpoint/model`, over the model variable and the
    /// configuration's, for the session the command line opens.
    pub(crate) model: Option<String>,
    pub(crate) sandboxing: Sandboxing,
    /// `--remote`: remote is turned on as the session starts.
    pub(crate) remote: bool,
}

/// Runs the interactive session `opening` names, then each one `/resume`
/// picks, each as `flags` set it but the model, which is the first's
/// alone, and returns the exit code.
pub(crate) fn main(opening: Opening, flags: &Flags) -> ExitCode {
    // As in `exec`: every key read joins this redactor, and a failure is
    // redacted with what was known when it happened.
    let mut redactor = Redactor::new();
    let known = Arc::new(RwLock::new(None));
    install_panic_hook(Arc::clone(&known));
    if !utf8_locale(|name| env::var_os(name)) {
        openclank_tui::use_plain_forms();
    }
    if cfg!(windows) && !has_heavy_angle(|name| env::var_os(name)) {
        openclank_tui::use_plain_selector();
    }
    // As no-color.org asks: set and not empty.
    if env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        openclank_tui::use_no_color();
    }
    match sessions(opening, flags, &mut redactor, &known) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report::failure(&error, &redactor);
            ExitCode::FAILURE
        }
    }
}

/// Whether the locale the first of `LC_ALL`, `LC_CTYPE` and `LANG` that
/// `variable` holds names is UTF-8; none names the C locale, which isn't.
/// Windows terminals take UTF-8 whatever the variables say.
fn utf8_locale(variable: impl Fn(&str) -> Option<OsString>) -> bool {
    if cfg!(windows) {
        return true;
    }
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|name| variable(name).filter(|value| !value.is_empty()))
        .is_some_and(|locale| {
            let locale = locale.to_string_lossy().to_ascii_lowercase();
            locale.contains("utf-8") || locale.contains("utf8")
        })
}

/// Whether `variable` names a Windows terminal known to draw `❯`: a subset of
/// the variables command-line tools commonly read for Unicode support. The
/// classic console names itself nowhere, and its font, Consolas, has no `❯`.
fn has_heavy_angle(variable: impl Fn(&str) -> Option<OsString>) -> bool {
    let is = |name, known: &str| variable(name).is_some_and(|value| value == known);
    variable("WT_SESSION").is_some_and(|value| !value.is_empty())
        || is("TERM_PROGRAM", "vscode")
        || is("TERM", "xterm-256color")
        || is("TERM", "alacritty")
        || is("TERMINAL_EMULATOR", "JetBrains-JediTerm")
        || is("ConEmuTask", "{cmd::Cmder}")
}

/// What a session hands the next one `/clear`, `/resume`, `/fork`,
/// `/setup` or `/mcp` opens: the mode it ended in, not the one the program
/// started in, whether the sandbox stays off, and the phone remote; for a fork the message picked, for its
/// input, and the reads outside the folder you allowed; the model in force,
/// or setup's, and what setup says; after `/mcp`, what changed.
#[derive(Default)]
struct Carried {
    /// The fullscreen view, still up unless `/setup` asked in between.
    screen: Option<Restore>,
    mode: Option<PermissionMode>,
    /// The sandbox on or off, as the session that ended had it if it's
    /// opened again.
    sandboxing: Option<Sandboxing>,
    /// The same remote, on or off, so a paired phone stays connected.
    remote: Option<Box<dyn Remote>>,
    draft: Option<String>,
    reads: Vec<PathBuf>,
    /// As `endpoint/model` with its effort.
    model: Option<(String, Option<Effort>)>,
    /// The note the session opens with.
    said: Option<String>,
    /// What `/mcp` changed, which the session says.
    servers: Option<ServersChanged>,
}

/// How a session ended that opens another.
struct Ended {
    next: Next,
    /// The fullscreen view, left up for the session opened next.
    screen: Option<Restore>,
    /// The session that ended, which `/setup` and `/mcp` open again.
    session: SessionId,
    mode: Option<PermissionMode>,
    /// Whether auto ran commands without the sandbox.
    sandbox_off: bool,
    remote: Option<Box<dyn Remote>>,
    /// The session model in force, as `endpoint/model`, and its effort.
    model: Option<(String, Option<Effort>)>,
}

/// Runs the session `opening` names, then each one `/clear`, `/resume`,
/// `/fork`, `/setup` or `/mcp` opens next, until one ends with none to open or a
/// signal ends the process.
fn sessions(
    mut opening: Opening,
    flags: &Flags,
    redactor: &mut Redactor,
    known: &Known,
) -> Result<(), InteractiveError> {
    // One runtime for the process, so a signal between two sessions is seen
    // too.
    let runtime = launch::runtime().map_err(InteractiveError::Runtime)?;
    let signals = Signals::listen(&runtime).map_err(InteractiveError::Signal)?;
    let mut carried = Carried::default();
    let mut flags = flags.clone();
    loop {
        let ended = run(
            opening, carried, &flags, redactor, known, &runtime, &signals,
        )?;
        let Some(ended) = ended.filter(|_| !signals.quit.is_cancelled()) else {
            return Ok(());
        };
        // The launch line's model is the first session's: one opened later
        // runs on the model kept, or else on the one it names last.
        flags.model = None;
        let (mode, sandboxing) =
            carried_over(&ended.next, ended.mode, ended.sandbox_off, flags.sandboxing);
        carried = Carried {
            screen: ended.screen,
            mode,
            sandboxing: Some(sandboxing),
            remote: ended.remote,
            model: model_kept(&ended.next, ended.model),
            ..Carried::default()
        };
        opening = match ended.next {
            Next::Resume(picked) => Opening::Resume(picked),
            Next::Fork { fork, draft, reads } => {
                carried.draft = draft;
                carried.reads = reads;
                Opening::Resume(fork)
            }
            Next::New => Opening::New,
            Next::Reopen(changed) => {
                carried.servers = Some(changed);
                Opening::Resume(ended.session)
            }
            Next::Setup => {
                let (said, model) = set_up(redactor, known, &runtime, &signals);
                carried.said = Some(said);
                let effort = carried.model.as_ref().and_then(|(_, effort)| *effort);
                carried.model = model.map(|model| (model, effort)).or(carried.model);
                Opening::Resume(ended.session)
            }
        };
        // A quit while setup asked.
        if signals.quit.is_cancelled() {
            return Ok(());
        }
    }
}

/// Runs setup's questions at the terminal between two sessions, every key
/// read joining `redactor`; until the next session publishes it, a panic
/// writes its location alone. Returns what the next session says of it,
/// and the model setup set up, which it runs on.
fn set_up(
    redactor: &mut Redactor,
    known: &Known,
    runtime: &Runtime,
    signals: &Signals,
) -> (String, Option<String>) {
    if let Ok(mut held) = known.write() {
        *held = None;
    }
    #[cfg(all(test, unix))]
    process_tests::at(process_tests::Point::Setup);
    let stopped = || signals.quit.is_cancelled();
    let set_up = asking(runtime, signals, || {
        let mut questions = Questions::open(&stopped)?;
        let (done, read) = setup::on(&mut questions, mem::take(redactor), setup::run);
        *redactor = read;
        done
    });
    match set_up {
        Ok(model) => (
            format!("Set up {model}; this session now runs on it. /model switches back."),
            Some(model.to_string()),
        ),
        Err(error) => (
            redactor.redact(&format!("setup: {error}")).into_owned(),
            None,
        ),
    }
}

/// Asks with `ask` at a terminal that, once closed, can keep it from seeing
/// the hang-up, as the interface's thread can't, so a hang-up meanwhile
/// ends the process. No session runs then that the exit would leave
/// behind.
fn asking<T>(runtime: &Runtime, signals: &Signals, ask: impl FnOnce() -> T) -> T {
    let hung_up = signals.hung_up.clone();
    let watcher = runtime.spawn(async move {
        hung_up.cancelled().await;
        openclank_tui::restore();
        end_hung_up(true);
    });
    let answer = ask();
    watcher.abort();
    answer
}

/// What ends the session from outside: SIGINT, SIGTERM or SIGHUP cancels
/// `quit`, and SIGHUP or the terminal hanging up cancels `hung_up` too.
struct Signals {
    quit: CancellationToken,
    hung_up: CancellationToken,
}

impl Signals {
    /// Installs the handlers and listens on `runtime`'s worker, so a session
    /// that never yields cannot keep a signal from being seen. Replacing
    /// SIGHUP's default lets a closed terminal stop what the session started
    /// before the process ends.
    #[cfg(unix)]
    fn listen(runtime: &Runtime) -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        let hung_up = CancellationToken::new();
        let quit = hung_up.child_token();
        let _context = runtime.enter();
        for (kind, token) in [
            (SignalKind::interrupt(), quit.clone()),
            (SignalKind::terminate(), quit.clone()),
            (SignalKind::hangup(), hung_up.clone()),
        ] {
            let mut received = signal(kind)?;
            runtime.spawn(async move {
                received.recv().await;
                token.cancel();
            });
        }
        watch_terminal(hung_up.clone())?;
        Ok(Self { quit, hung_up })
    }

    /// Installs the handlers and listens on `runtime`'s worker: Ctrl-Break,
    /// or Ctrl+C while no interface reads it as a key, quits, and a closed
    /// window or a logoff ends the session as a hung-up terminal does,
    /// before Windows ends the process.
    #[cfg(windows)]
    fn listen(runtime: &Runtime) -> io::Result<Self> {
        use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_logoff};
        let hung_up = CancellationToken::new();
        let quit = hung_up.child_token();
        let _context = runtime.enter();
        let (mut broken, mut interrupted) = (ctrl_break()?, ctrl_c()?);
        let (mut closed, mut logged_off) = (ctrl_close()?, ctrl_logoff()?);
        let quitting = quit.clone();
        runtime.spawn(async move {
            tokio::select! {
                _ = broken.recv() => {}
                _ = interrupted.recv() => {}
            }
            quitting.cancel();
        });
        let ending = hung_up.clone();
        runtime.spawn(async move {
            std::future::poll_fn(|context| {
                if closed.poll_recv(context).is_ready() || logged_off.poll_recv(context).is_ready()
                {
                    std::task::Poll::Ready(())
                } else {
                    std::task::Poll::Pending
                }
            })
            .await;
            ending.cancel();
        });
        Ok(Self { quit, hung_up })
    }
}

/// Cancels `hung_up` once the terminal on standard input hangs up. One that
/// isn't the process's controlling terminal hangs up without a SIGHUP, and
/// its reads then end at once and forever, which the interface can't see.
#[cfg(unix)]
fn watch_terminal(hung_up: CancellationToken) -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::Errno;
    // A poll already waiting isn't always woken by the hang-up on macOS.
    let again = Timespec {
        tv_sec: 0,
        tv_nsec: 500_000_000,
    };
    let watching = thread::Builder::new().name("terminal-hang-up".to_owned());
    watching.spawn(move || {
        let input = io::stdin();
        // Asking for the hang-up alone leaves input to the interface.
        let mut terminal = [PollFd::new(&input, PollFlags::HUP)];
        loop {
            let polled = poll(&mut terminal, Some(&again));
            let seen = terminal[0].revents();
            match polled {
                Ok(_) if seen.contains(PollFlags::HUP) => return hung_up.cancel(),
                Ok(0) | Err(Errno::INTR) => {}
                // Poll can't watch this terminal, so there is no hang-up to wait for.
                Ok(_) | Err(_) => return,
            }
        }
    })?;
    Ok(())
}

/// Ends the process once the session of a terminal that hung up has
/// written its last record, with 1 if the session `failed`: the interface
/// cannot return, since reading a terminal that hung up loops for good
/// (<https://github.com/crossterm-rs/crossterm/issues/793>).
#[expect(
    clippy::exit,
    reason = "the interface's thread never returns from a terminal that hung up"
)]
fn end_hung_up(failed: bool) -> ! {
    // The exit drops nothing, so the relay remote runs here is stopped first.
    crate::remote::stop_local_relay();
    process::exit(i32::from(failed))
}

/// Installs, for the rest of the process and every thread, the hook that
/// restores the terminal on a panic and then writes one line: the panic's
/// location and message, redacted by `known` once it holds the session's
/// keys, and the location alone before, since a panic while a key is being
/// read could quote it. No earlier hook runs and no backtrace is printed.
fn install_panic_hook(known: Arc<Known>) {
    panic::set_hook(Box::new(move |info| {
        openclank_tui::restore();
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
        || format!("openclank: panicked at {location}\n"),
        |redactor| {
            let line = format!("openclank: panicked at {location}: {message}");
            format!("{}\n", redactor.redact(&line))
        },
    )
}

/// Runs one session on `runtime` to its end, a quit when `signals` say so,
/// with what the session before it `carried`, and returns how it ended if
/// another session opens next.
fn run(
    opening: Opening,
    carried: Carried,
    flags: &Flags,
    redactor: &mut Redactor,
    known: &Known,
    runtime: &Runtime,
    signals: &Signals,
) -> Result<Option<Ended>, InteractiveError> {
    #[cfg(all(test, unix))]
    process_tests::reopening(carried.screen.is_some());
    let mut place = launch::place(opening)?;
    let connection = connection(&place, carried.model.as_ref(), flags, redactor)?;
    let mode = carried
        .mode
        .unwrap_or_else(|| launch::mode(flags.mode, connection.mode));
    let sandboxing = carried.sandboxing.unwrap_or(flags.sandboxing);
    #[cfg(all(test, unix))]
    process_tests::at(process_tests::Point::Unpublished);
    // No key is read after this until the next session, so the hook's copy
    // holds every one.
    if let Ok(mut held) = known.write() {
        *held = Some(redactor.clone());
    }
    #[cfg(all(test, unix))]
    process_tests::at(process_tests::Point::Published);
    openclank_tui::theme::use_theme(connection.theme, connection.colors.clone());
    let fresh_remote = carried.remote.is_none();
    let remote = carried.remote.or_else(|| {
        place
            .remote(runtime.handle().clone())
            .map(|runner| Box::new(runner) as Box<dyn Remote>)
    });
    let app = interface(&place, &connection, remote, sandboxing);
    let mut details = place.details();
    let prompts = place.prompts();
    let earlier = prompts.earlier().map_err(InteractiveError::Prompts)?;
    let (emit, events) = event_channel();
    let quit = &signals.quit;
    let mut screen = asking(runtime, signals, || {
        #[cfg(all(test, unix))]
        process_tests::trusting(carried.screen.is_some());
        launch::trust_folder(&mut place, &connection, sandboxing, carried.screen, quit)
    })?;
    // Written over the view, these would be gone once the session draws.
    let mut kept = screen.is_some().then(Vec::new);
    let started = launch::start(
        place,
        connection,
        mode,
        sandboxing,
        emit,
        IfHeld::TakeOver,
        quit,
        &mut kept,
    )
    .map_err(|error| not_started(error, screen.take(), kept.take()))?;
    details.push(project_guidance(&started.project_guidance));
    let mut app = app
        .with_start(&started.start)
        .with_skills(started.menu)
        .with_path_entries(started.path_entries)
        .with_details(details)
        .with_doctor(crate::doctor::in_session(started.start.mcp))
        .with_sessions(Box::new(started.others));
    if flags.remote && fresh_remote {
        app.start_remote();
    }
    // The project's history comes last, so its order wins over a resumed
    // session's own.
    app.history(&started.history);
    let mut app = app.with_prompts(Box::new(prompts), earlier);
    if let Some(draft) = carried.draft {
        app.paste(&draft);
    }
    let said = kept.into_iter().flatten().chain(carried.said);
    said.for_each(|line| app.notice(&line));
    if let Some(changed) = carried.servers {
        app.servers_changed(&changed);
    }
    let mut session = started.session;
    let id = session.id();
    session.keep_reads(carried.reads);
    let returned = CancellationToken::new();
    let (sender, commands) = mpsc::channel(64);
    let engine = start_engine(session, commands, runtime, signals, returned.clone());
    let mut send = |command: Command| {
        #[cfg(all(test, unix))]
        process_tests::on_command(&command);
        // A session that stopped takes no more commands; its events say so.
        let _ = sender.blocking_send(command);
    };
    let shown = openclank_tui::run(&mut app, screen, &events, &mut send);
    #[cfg(all(test, unix))]
    process_tests::interface_returned(shown.as_ref().err().map(|error| format!("{error:?}")));
    // A closed channel ends an interactive session as a quit, so an
    // interface that failed still leaves a clean shutdown behind it.
    drop(sender);
    returned.cancel();
    let ended = engine.join().map_err(|_| InteractiveError::Engine)?;
    let screen = shown.map_err(InteractiveError::Terminal)?;
    ended.map_err(InteractiveError::Session)?;
    let (mode, sandbox_off, model) = (app.mode(), app.sandbox_off(), app.model());
    // A session that ends with no other to open takes the remote with it.
    let remote = app.take_remote();
    Ok(app.into_next().map(|next| Ended {
        next,
        screen,
        session: id,
        mode,
        sandbox_off,
        remote,
        model,
    }))
}

/// Leaves the view `screen` holds up, then writes the lines `kept` for the
/// session that didn't start to standard error, above why it didn't.
fn not_started(
    error: LaunchError,
    screen: Option<Restore>,
    kept: Option<Vec<String>>,
) -> LaunchError {
    drop(screen);
    let written = kept
        .into_iter()
        .flatten()
        .try_for_each(|line| launch::say(line, &mut None));
    written.map_or_else(LaunchError::Output, |()| error)
}

/// Runs `session` on a thread of its own, which ends once the interface has
/// `returned` too: until then the terminal can hang up and keep it from
/// returning, which ends the process.
fn start_engine(
    session: Session,
    commands: mpsc::Receiver<Command>,
    runtime: &Runtime,
    signals: &Signals,
    returned: CancellationToken,
) -> JoinHandle<Result<Option<TurnEnd>, SessionError>> {
    // The thread ends the process then without waiting for an interface to
    // leave the view, so none is drawn.
    if signals.hung_up.is_cancelled() {
        openclank_tui::restore();
    }
    let runtime = runtime.handle().clone();
    let (quit, hung_up) = (signals.quit.clone(), signals.hung_up.clone());
    thread::spawn(move || {
        #[cfg(all(test, unix))]
        process_tests::register_engine();
        let ended = runtime.block_on(session.run(commands, Ending::Interactive, quit));
        #[cfg(all(test, unix))]
        process_tests::session_ended();
        runtime.block_on(async {
            tokio::select! {
                biased;
                () = hung_up.cancelled() => end_hung_up(ended.is_err()),
                () = returned.cancelled() => {}
            }
        });
        ended
    })
}

/// The connection a session at `place` runs on: the model `kept`, at its
/// effort, when the session before it kept one, or else as
/// [`launch::connection_at`] finds it for `flags`' model.
fn connection(
    place: &Place,
    kept: Option<&(String, Option<Effort>)>,
    flags: &Flags,
    redactor: &mut Redactor,
) -> Result<Connection, LaunchError> {
    let Some((model, effort)) = kept else {
        return launch::connection_at(place, flags.model.as_deref(), redactor);
    };
    let mut connection = launch::connection_at(place, Some(model), redactor)?;
    connection.binding.effort = *effort;
    Ok(connection)
}

/// Where the session sends its events, and where the interface reads them.
fn event_channel() -> (EventSink, std_mpsc::Receiver<Event>) {
    let (sink, events) = std_mpsc::channel();
    #[cfg(all(test, unix))]
    process_tests::on_channel(&sink);
    // The interface may be gone when an event comes; the record holds it.
    let emit: EventSink = Box::new(move |event| {
        #[cfg(all(test, unix))]
        process_tests::on_event(&event);
        let _ = sink.send(event);
    });
    (emit, events)
}

/// The interface for a session at `place` on `connection`, with `remote`.
fn interface(
    place: &Place,
    connection: &Connection,
    remote: Option<Box<dyn Remote>>,
    sandboxing: Sandboxing,
) -> App {
    let mut app = App::new(Arc::clone(&connection.redactor));
    if let Some(personal) = place.personal() {
        app = app.with_personal(Box::new(personal));
    }
    if let Some(remote) = remote {
        app = app.with_remote(remote);
    }
    app.with_auto(sandboxing.auto(connection.network))
        .with_models(connection.models.names())
        .with_reasoning(connection.models.reasoning())
        .with_model_names(connection.models.short_names())
        .with_model_prices(connection.models.prices())
        .with_model_details(connection.models.details())
        .with_added_endpoints(connection.models.added(paths::config_dir()))
        .with_view(connection.view)
        .with_screen(connection.tui)
        .with_usage(connection.usage)
        .with_git_root(place.git_root().map(Path::to_owned))
}

/// The mode and whether the sandbox is on that a session ended in
/// `mode`, with the sandbox off when `sandbox_off`, hands the one `next`
/// opens: the same session, opened again by `/setup` or `/mcp`, keeps both,
/// and another gets the mode [`handed_on`] says and the sandbox as the
/// program started.
fn carried_over(
    next: &Next,
    mode: Option<PermissionMode>,
    sandbox_off: bool,
    sandboxing: Sandboxing,
) -> (Option<PermissionMode>, Sandboxing) {
    match next {
        Next::Setup | Next::Reopen(_) => (mode, Sandboxing::from_flag(sandbox_off)),
        Next::Resume(_) | Next::Fork { .. } | Next::New => {
            (handed_on(mode, sandbox_off, sandboxing), sandboxing)
        }
    }
}

/// The session model and its effort that a session ended on, `model`,
/// hands the one `next` opens: `/clear`, `/setup` and `/mcp` keep it, and a
/// session resumed or forked runs on the one it names last, at its effort.
fn model_kept(
    next: &Next,
    model: Option<(String, Option<Effort>)>,
) -> Option<(String, Option<Effort>)> {
    match next {
        Next::New | Next::Setup | Next::Reopen(_) => model,
        Next::Resume(_) | Next::Fork { .. } => None,
    }
}

/// The mode a session hands the next one: not auto from one that turned
/// the sandbox off without `--no-sandbox`, so the next starts as the
/// program did.
fn handed_on(
    mode: Option<PermissionMode>,
    sandbox_off: bool,
    sandboxing: Sandboxing,
) -> Option<PermissionMode> {
    mode.filter(|&mode| {
        mode != PermissionMode::Auto || !sandbox_off || sandboxing == Sandboxing::Off
    })
}

#[cfg(test)]
mod tests {
    use openclank_core::record::{Effort, PermissionMode, SessionId};
    use openclank_core::redact::Redactor;
    use openclank_tui::Next;
    use openclank_tui::settings::ServersChanged;

    use super::{carried_over, handed_on, model_kept, panic_line};
    use crate::launch::Sandboxing;

    #[test]
    fn the_same_session_opened_again_keeps_the_sandbox_as_it_was_and_another_as_launched() {
        let auto = Some(PermissionMode::Auto);
        let changed = ServersChanged::Removed {
            name: "files".to_owned(),
            rule: false,
        };
        // `/setup` opens the same session again whether it saved, failed or
        // was cancelled.
        for same in [Next::Setup, Next::Reopen(changed)] {
            for launched in [Sandboxing::On, Sandboxing::Off] {
                assert_eq!(
                    carried_over(&same, auto, true, launched),
                    (auto, Sandboxing::Off)
                );
                assert_eq!(
                    carried_over(&same, auto, false, launched),
                    (auto, Sandboxing::On)
                );
            }
        }
        let fork = Next::Fork {
            fork: SessionId::generate(),
            draft: None,
            reads: Vec::new(),
        };
        for other in [Next::New, Next::Resume(SessionId::generate()), fork] {
            assert_eq!(
                carried_over(&other, auto, true, Sandboxing::On),
                (None, Sandboxing::On)
            );
            assert_eq!(
                carried_over(&other, auto, false, Sandboxing::On),
                (auto, Sandboxing::On)
            );
            assert_eq!(
                carried_over(&other, auto, false, Sandboxing::Off),
                (auto, Sandboxing::Off)
            );
        }
    }

    #[test]
    fn clear_setup_and_mcp_keep_the_model_in_force_and_a_resumed_session_runs_on_its_own() {
        let model = Some(("local/qwen".to_owned(), Some(Effort::High)));
        let changed = ServersChanged::Removed {
            name: "files".to_owned(),
            rule: false,
        };
        for kept in [Next::New, Next::Setup, Next::Reopen(changed)] {
            assert_eq!(model_kept(&kept, model.clone()), model);
        }
        let fork = Next::Fork {
            fork: SessionId::generate(),
            draft: None,
            reads: Vec::new(),
        };
        for own in [Next::Resume(SessionId::generate()), fork] {
            assert_eq!(model_kept(&own, model.clone()), None);
        }
    }

    #[test]
    fn auto_without_the_sandbox_is_not_handed_on_without_the_flag() {
        let auto = Some(PermissionMode::Auto);
        assert_eq!(handed_on(auto, false, Sandboxing::On), auto);
        assert_eq!(handed_on(auto, true, Sandboxing::On), None);
        assert_eq!(handed_on(auto, true, Sandboxing::Off), auto);
        let read = Some(PermissionMode::Read);
        assert_eq!(handed_on(read, true, Sandboxing::On), read);
    }

    #[cfg(unix)]
    #[test]
    fn the_first_locale_variable_set_decides_whether_it_is_utf8() {
        let locale = |values: [&str; 3]| {
            super::utf8_locale(|name| {
                let at = ["LC_ALL", "LC_CTYPE", "LANG"]
                    .iter()
                    .position(|&n| n == name)?;
                Some(values[at].into())
            })
        };
        assert!(locale(["", "", "en_US.UTF-8"]));
        assert!(locale(["", "C.utf8", "C"]));
        assert!(!locale(["C", "", "en_US.UTF-8"]));
        assert!(!locale(["", "", ""]));
    }

    #[test]
    fn only_a_terminal_known_to_draw_the_heavy_angle_has_it() {
        let named = |name: &str, value: &str| {
            super::has_heavy_angle(|asked| (asked == name).then(|| value.into()))
        };
        assert!(named("WT_SESSION", "0c5b"));
        assert!(named("TERM_PROGRAM", "vscode"));
        assert!(named("TERM", "xterm-256color") && named("TERM", "alacritty"));
        assert!(named("TERMINAL_EMULATOR", "JetBrains-JediTerm"));
        assert!(named("ConEmuTask", "{cmd::Cmder}"));
        assert!(!named("PROCESSOR_ARCHITECTURE", "AMD64"));
        assert!(!named("WT_SESSION", "") && !named("TERM", "cygwin"));
    }

    #[test]
    fn a_panic_is_one_redacted_line_once_the_keys_are_held() {
        assert_eq!(
            panic_line(None, "src/a.rs:1:2", "saw abcdefgh-1234"),
            "openclank: panicked at src/a.rs:1:2\n"
        );
        let mut known = Redactor::new();
        assert_eq!(known.add_key("abcdefgh-1234"), Ok(()));
        assert_eq!(
            panic_line(Some(&known), "src/a.rs:1:2", "saw abcdefgh-1234"),
            "openclank: panicked at src/a.rs:1:2: saw [REDACTED:credential]\n"
        );
        let mut colliding = Redactor::new();
        assert_eq!(colliding.add_key("panicked"), Ok(()));
        assert_eq!(
            panic_line(Some(&colliding), "src/a.rs:1:2", "boom"),
            "openclank: [REDACTED:credential] at src/a.rs:1:2: boom\n"
        );
    }
}

#[cfg(test)]
#[cfg(unix)]
mod process_tests;
