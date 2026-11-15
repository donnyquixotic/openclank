//! Command-line startup and routing for `oclank`, shared by the binary and
//! its application tests. Configuration, sessions and output remain private
//! to this entry point.

#[cfg(target_os = "linux")]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Direct preparation and blocking transport helpers retain test-only callers."
    )
)]
mod command;
mod config;
mod connect;
mod doctor;
mod exec;
mod filesystem;
#[cfg(test)]
mod fixture;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "The private Git binding and config audit await transport, submodule and consent integration"
    )
)]
mod git;
mod interactive;
mod keys;
mod launch;
mod paths;
mod policy_sources;
mod recovery;
mod report;
mod repository;
mod setup;
mod store;

use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// OpenClank, a terminal coding harness.
#[derive(Debug, Parser)]
// `bin_name` keeps the usage line at `oclank` on every platform; without it
// clap shows the executable file name, which is `oclank.exe` on Windows.
#[command(
    name = "oclank",
    bin_name = "oclank",
    version,
    about,
    args_conflicts_with_subcommands = true
)]
struct Cli {
    /// Settles interrupted work in a recorded session.
    #[arg(long, value_name = "SESSION_ID", conflicts_with = "continue_session")]
    resume: Option<OsString>,
    /// Settles interrupted work in the newest session for this directory.
    #[arg(long = "continue", conflicts_with = "resume")]
    continue_session: bool,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    Exec(exec::Args),
    /// Checks the configuration and what a session needs.
    Doctor,
    /// Picks an endpoint and a model and stores the endpoint's key.
    Setup,
}

/// Parses the command line, runs the selected command and returns its exit code.
#[must_use]
pub fn run() -> ExitCode {
    #[cfg(target_os = "linux")]
    if let Some(code) = command::helper::dispatch() {
        return code;
    }
    #[cfg(target_os = "linux")]
    if let Some(code) = command::supervisor::dispatch() {
        return code;
    }
    let cli = Cli::parse();
    if let Some(choice) = cli.recovery() {
        return recovery::entry::main(choice, Streams::now());
    }
    match cli.command {
        Some(Commands::Exec(args)) => exec::main(&args),
        Some(Commands::Doctor) => doctor::main(),
        Some(Commands::Setup) => setup::main(setup::Then::Exit),
        None => match bare(Streams::now(), configured()) {
            Bare::Setup => first_run(),
            Bare::Session => interactive::main(),
            Bare::NeedsTerminal => {
                // A silent exit would read as success; the message is best
                // effort because stderr may be closed.
                let _ = writeln!(
                    io::stderr().lock(),
                    "oclank: the interactive session needs a terminal; use `oclank exec`"
                );
                ExitCode::FAILURE
            }
        },
    }
}

impl Cli {
    fn recovery(&self) -> Option<recovery::entry::Choice<'_>> {
        self.resume
            .as_deref()
            .map(recovery::entry::Choice::Resume)
            .or_else(|| {
                self.continue_session
                    .then_some(recovery::entry::Choice::Continue)
            })
    }
}

/// Whether standard input and output are terminals.
#[derive(Clone, Copy)]
pub(crate) struct Streams {
    input: bool,
    output: bool,
}

impl Streams {
    fn now() -> Self {
        Self {
            input: io::stdin().is_terminal(),
            output: io::stdout().is_terminal(),
        }
    }
}

/// What `oclank` with no subcommand does.
#[derive(Debug, PartialEq, Eq)]
enum Bare {
    /// Set up first, at a terminal that has no configuration yet.
    Setup,
    Session,
    NeedsTerminal,
}

const fn bare(streams: Streams, configured: bool) -> Bare {
    match (streams.input, configured) {
        (true, false) => Bare::Setup,
        (true, true) if streams.output => Bare::Session,
        _ => Bare::NeedsTerminal,
    }
}

/// The first `oclank` at a terminal: setup, then the session it set up in
/// this directory, as other coding assistants open one after their first
/// sign-in.
fn first_run() -> ExitCode {
    set_up_then_open(
        || setup::main(setup::Then::OpenSession),
        || bare(Streams::now(), configured()),
        interactive::main,
    )
}

/// Runs `setup`, then `session` when setup succeeded and `route`, asked
/// after it, says a session can open; otherwise setup's exit code stands.
fn set_up_then_open(
    setup: impl FnOnce() -> ExitCode,
    route: impl FnOnce() -> Bare,
    session: impl FnOnce() -> ExitCode,
) -> ExitCode {
    let code = setup();
    if code == ExitCode::SUCCESS && route() == Bare::Session {
        session()
    } else {
        code
    }
}

/// Whether a configuration file exists where one is looked for.
fn configured() -> bool {
    paths::config_dir().is_some_and(|dir| dir.join(config::FILE).exists())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::process::ExitCode;

    use super::{Bare, Cli, Streams, bare, set_up_then_open};
    use clap::Parser as _;

    const fn streams(input: bool, output: bool) -> Streams {
        Streams { input, output }
    }

    #[test]
    fn recovery_flags_select_only_bare_invocations() {
        let id = "019a6d0e-7c00-7000-8000-000000000001";
        let cli = Cli::try_parse_from(["oclank", "--resume", id]).unwrap();
        assert_eq!(
            cli.recovery(),
            Some(crate::recovery::entry::Choice::Resume(id.as_ref()))
        );
        let cli = Cli::try_parse_from(["oclank", "--continue"]).unwrap();
        assert_eq!(
            cli.recovery(),
            Some(crate::recovery::entry::Choice::Continue)
        );
        assert!(Cli::try_parse_from(["oclank", "--resume"]).is_err());
        assert!(Cli::try_parse_from(["oclank", "--resume", id, "--continue"]).is_err());
        for command in ["exec", "doctor", "setup"] {
            assert!(Cli::try_parse_from(["oclank", "--resume", id, command]).is_err());
            assert!(Cli::try_parse_from(["oclank", "--continue", command]).is_err());
        }
    }

    #[test]
    fn a_bare_oclank_sets_up_first_then_opens_the_session_at_a_terminal() {
        assert_eq!(bare(streams(true, true), false), Bare::Setup);
        // Setup asks on standard input, so it runs even when output is piped.
        assert_eq!(bare(streams(true, false), false), Bare::Setup);
        assert_eq!(bare(streams(true, true), true), Bare::Session);
        assert_eq!(bare(streams(true, false), true), Bare::NeedsTerminal);
        assert_eq!(bare(streams(false, true), true), Bare::NeedsTerminal);
        assert_eq!(bare(streams(false, true), false), Bare::NeedsTerminal);
    }

    #[test]
    fn the_session_opens_after_a_setup_that_saved_and_only_then() {
        let opened = &Cell::new(0);
        let open = |code: ExitCode| {
            move || {
                opened.set(opened.get() + 1);
                code
            }
        };
        // The configuration exists only once setup has run, so routing read
        // before setup would find none and open nothing.
        let saved = &Cell::new(false);
        let set_up = || {
            saved.set(true);
            ExitCode::SUCCESS
        };
        let route = || {
            if saved.get() {
                Bare::Session
            } else {
                Bare::Setup
            }
        };
        assert_eq!(
            set_up_then_open(set_up, route, open(ExitCode::FAILURE)),
            ExitCode::FAILURE
        );
        assert_eq!(opened.get(), 1);
        let cases = [
            (ExitCode::FAILURE, Bare::Session),
            (ExitCode::SUCCESS, Bare::Setup),
            (ExitCode::SUCCESS, Bare::NeedsTerminal),
        ];
        for (code, route) in cases {
            assert_eq!(
                set_up_then_open(|| code, || route, open(ExitCode::from(7))),
                code
            );
        }
        assert_eq!(opened.get(), 1);
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod native_fatal;

#[cfg(test)]
#[cfg(target_os = "linux")]
mod application_demo;
