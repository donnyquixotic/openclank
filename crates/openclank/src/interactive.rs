//! `openclank` at a terminal: a session in the inline interface, new or
//! resumed. The engine runs on its own thread and the interface on this
//! one; the session ends when the user quits, the interface stops, the
//! terminal hangs up, or SIGINT, SIGTERM or SIGHUP asks the process to end,
//! and what went wrong is said
//! once the terminal is restored. A session picked with `/resume` opens
//! once the current one has ended.

use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::panic;
use std::path::{Path, PathBuf};
use std::process::{self, ExitCode};
use std::sync::{Arc, RwLock, mpsc as std_mpsc};
use std::thread;

use openclank_core::frontend::Command;
use openclank_core::record::PermissionMode;
use openclank_core::redact::Redactor;
use openclank_core::session::{Ending, EventSink, SessionError};
use openclank_tui::{App, Next};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::launch::{self, LaunchError, Mode, Opening, Sandboxing};
use crate::{paths, report};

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
    /// configuration's.
    pub(crate) model: Option<String>,
    pub(crate) sandboxing: Sandboxing,
    /// `--remote`: remote is turned on as the session starts.
    pub(crate) remote: bool,
}

/// Runs the interactive session `opening` names, then each one `/resume`
/// picks, each as `flags` set it, and returns the exit code.
pub(crate) fn main(opening: Opening, flags: &Flags) -> ExitCode {
    // As in `exec`: every key read joins this redactor, and a failure is
    // redacted with what was known when it happened.
    let mut redactor = Redactor::new();
    let known = Arc::new(RwLock::new(None));
    install_panic_hook(Arc::clone(&known));
    if !utf8_locale(|name| env::var_os(name)) {
        openclank_tui::use_plain_forms();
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

/// What a session hands the next one `/clear`, `/resume` or `/fork` opens:
/// the mode it ended in, not the one the program started in, and for a
/// fork the message picked, for its input, and the reads outside the
/// folder you allowed.
#[derive(Default)]
struct Carried {
    mode: Option<PermissionMode>,
    draft: Option<String>,
    reads: Vec<PathBuf>,
}

/// Runs the session `opening` names, then each one `/resume` picks, until
/// one ends without a pick or a signal ends the process.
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
    loop {
        match run(opening, carried, flags, redactor, known, &runtime, &signals)? {
            Some(_) if signals.quit.is_cancelled() => return Ok(()),
            Some((next, mode)) => {
                carried = Carried {
                    mode,
                    ..Carried::default()
                };
                opening = match next {
                    Next::Resume(picked) => Opening::Resume(picked),
                    Next::Fork { fork, draft, reads } => {
                        carried.draft = draft;
                        carried.reads = reads;
                        Opening::Resume(fork)
                    }
                    Next::New => Opening::New,
                };
            }
            None => return Ok(()),
        }
    }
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
        watch_terminal(hung_up.clone());
        Ok(Self { quit, hung_up })
    }

    /// Installs the handlers and listens on `runtime`'s worker: Ctrl-Break
    /// quits, and a closed window or a logoff ends the session as a hung-up
    /// terminal does, before Windows ends the process.
    #[cfg(windows)]
    fn listen(runtime: &Runtime) -> io::Result<Self> {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_logoff};
        let hung_up = CancellationToken::new();
        let quit = hung_up.child_token();
        let _context = runtime.enter();
        let (mut broken, mut closed, mut logged_off) =
            (ctrl_break()?, ctrl_close()?, ctrl_logoff()?);
        let quitting = quit.clone();
        runtime.spawn(async move {
            broken.recv().await;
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
fn watch_terminal(hung_up: CancellationToken) {
    use rustix::event::{PollFd, PollFlags, poll};
    use std::time::Duration;
    thread::spawn(move || {
        let input = io::stdin();
        // Asking for the hang-up alone leaves input to the interface.
        let mut terminal = [PollFd::new(&input, PollFlags::HUP)];
        loop {
            let polled = poll(&mut terminal, None);
            let seen = terminal[0].revents();
            match polled {
                Err(rustix::io::Errno::INTR) => {}
                Ok(_) if seen.contains(PollFlags::HUP) => return hung_up.cancel(),
                // A terminal poll can't watch has no hang-up to wait for.
                Err(_) => return,
                Ok(_) if seen.contains(PollFlags::NVAL) => return,
                // macOS's poll also returns while input waits to be read.
                Ok(_) => thread::sleep(Duration::from_millis(100)),
            }
        }
    });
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
/// in the `kept` mode if the session before it left one, and returns the
/// session `/clear` or `/resume` opens next, if any, with the mode this one
/// ended in.
fn run(
    opening: Opening,
    carried: Carried,
    flags: &Flags,
    redactor: &mut Redactor,
    known: &Known,
    runtime: &Runtime,
    signals: &Signals,
) -> Result<Option<(Next, Option<PermissionMode>)>, InteractiveError> {
    let mut place = launch::place(opening)?;
    let connection = launch::connection_at(&place, flags.model.as_deref(), redactor)?;
    let mode = carried
        .mode
        .unwrap_or_else(|| launch::mode(flags.mode, connection.mode));
    let sandboxing = flags.sandboxing;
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
    let mut app = App::new(Arc::clone(&connection.redactor));
    if let Some(personal) = place.personal() {
        app = app.with_personal(Box::new(personal));
    }
    if let Some(runner) = place.remote(runtime.handle().clone()) {
        app = app.with_remote(Box::new(runner));
    }
    let app = app
        .with_auto(sandboxing.auto(connection.network))
        .with_models(connection.models.names())
        .with_reasoning(connection.models.reasoning())
        .with_model_names(connection.models.short_names())
        .with_model_prices(connection.models.prices())
        .with_model_details(connection.models.details())
        .with_added_endpoints(connection.models.added(paths::config_dir()))
        .with_view(connection.view)
        .with_screen(connection.tui)
        .with_usage(connection.usage)
        .with_git_root(place.git_root().map(Path::to_owned));
    let mut details = place.details();
    let prompts = place.prompts();
    let earlier = prompts.earlier().map_err(InteractiveError::Prompts)?;
    let (sink, events) = std_mpsc::channel();
    // The interface may be gone when an event comes; the record holds it.
    let events_sink: EventSink = Box::new(move |event| {
        #[cfg(all(test, unix))]
        process_tests::on_event(&event);
        let _ = sink.send(event);
    });
    // The trust question reads a terminal that, once closed, can keep it
    // from seeing the hang-up, as the interface's thread can't, so a
    // hang-up while it's open ends the process. Nothing has started yet
    // that the exit would leave behind.
    let hung_up = signals.hung_up.clone();
    let watcher = runtime.spawn(async move {
        hung_up.cancelled().await;
        end_hung_up(true);
    });
    let trusted = launch::trust_folder(&mut place, &connection, sandboxing, &signals.quit);
    watcher.abort();
    trusted?;
    let started = launch::start(place, connection, mode, sandboxing, events_sink)?;
    details.push(crate::config::shown::project_guidance(
        &started.project_guidance,
    ));
    let mut app = app
        .with_start(&started.start)
        .with_details(details)
        .with_sessions(Box::new(started.others));
    if flags.remote {
        app.start_remote();
    }
    // The project's history comes last, so its order wins over a resumed
    // session's own.
    app.history(&started.history);
    let mut app = app.with_prompts(Box::new(prompts), earlier);
    if let Some(draft) = carried.draft {
        app.paste(&draft);
    }
    let mut session = started.session;
    session.keep_reads(carried.reads);
    let runtime = runtime.handle().clone();
    let (quit, hung_up) = (signals.quit.clone(), signals.hung_up.clone());
    let (sender, commands) = mpsc::channel(64);
    let engine = thread::spawn(move || {
        #[cfg(all(test, unix))]
        process_tests::register_engine();
        let ended = runtime.block_on(session.run(commands, Ending::Interactive, quit));
        if hung_up.is_cancelled() {
            end_hung_up(ended.is_err());
        }
        ended
    });
    let mut send = |command: Command| {
        #[cfg(all(test, unix))]
        process_tests::on_command(&command);
        // A session that stopped takes no more commands; its events say so.
        let _ = sender.blocking_send(command);
    };
    let shown = openclank_tui::run(&mut app, &events, &mut send);
    #[cfg(all(test, unix))]
    process_tests::interface_returned(shown.as_ref().err().map(|error| format!("{error:?}")));
    // A closed channel ends an interactive session as a quit, so an
    // interface that failed still leaves a clean shutdown behind it.
    drop(sender);
    let ended = engine.join().map_err(|_| InteractiveError::Engine)?;
    shown.map_err(InteractiveError::Terminal)?;
    ended.map_err(InteractiveError::Session)?;
    let mode = handed_on(app.mode(), app.sandbox_off(), flags.sandboxing);
    Ok(app.into_next().map(|next| (next, mode)))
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
    use openclank_core::record::PermissionMode;
    use openclank_core::redact::Redactor;

    use super::{handed_on, panic_line};
    use crate::launch::Sandboxing;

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
