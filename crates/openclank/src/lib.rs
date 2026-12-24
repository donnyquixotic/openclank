//! Command-line startup and routing for `openclank`, shared by the binary and
//! its application tests. Configuration, sessions and output remain private
//! to this entry point.

mod command;
mod config;
mod connect;
mod doctor;
mod exec;
mod filesystem;
#[cfg(test)]
mod fixture;
mod interactive;
mod keys;
mod launch;
mod mcp;
mod models;
mod paths;
mod process;
mod relay;
mod remote;
mod report;
mod servers;
mod setup;

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::{ArgAction, CommandFactory, Parser, Subcommand};
use clap_complete::Shell;
use openclank_core::record::SessionId;

use crate::launch::{Mode, Opening};

/// OpenClank, a terminal coding harness.
#[derive(Debug, Parser)]
// `bin_name` keeps the usage line at `openclank` on every platform; without it
// clap shows the executable file name, which is `openclank.exe` on Windows.
#[command(
    name = "openclank",
    bin_name = "openclank",
    version,
    disable_version_flag = true,
    about,
    args_conflicts_with_subcommands = true
)]
struct Cli {
    /// Continues a session of this directory, by its id.
    #[arg(long, value_name = "SESSION_ID", conflicts_with = "continue_session")]
    resume: Option<SessionId>,
    /// Continues the session of this directory used last.
    #[arg(long = "continue", conflicts_with = "resume")]
    continue_session: bool,
    /// The permission mode to start in, over the configured `mode`; ask by
    /// default.
    #[arg(long, value_enum)]
    mode: Option<Mode>,
    /// The model, as endpoint/model; it wins over the model variable and the
    /// configured model.
    #[arg(long, value_name = "ENDPOINT/MODEL")]
    model: Option<String>,
    /// In a start in auto, runs commands as you, without the sandbox or
    /// asking; in any mode, puts auto (no sandbox) on Shift+Tab.
    #[arg(long)]
    no_sandbox: bool,
    /// Turns remote on as the session starts, for your phone.
    #[arg(long)]
    remote: bool,
    /// Print version.
    #[arg(short = 'v', short_alias = 'V', long, action = ArgAction::Version)]
    version: (),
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
    /// Updates the model catalog.
    Models {
        #[command(subcommand)]
        action: models::Action,
    },
    /// Adds, lists and removes the MCP servers in your configuration.
    Mcp {
        #[command(subcommand)]
        action: servers::Action,
    },
    /// Serves the relay a session and its phone's page connect through.
    Relay(relay::Args),
    /// Forgets the phones paired for remote.
    Remote {
        #[command(subcommand)]
        action: remote::Action,
    },
    /// Prints a shell's completion script for `openclank`.
    Completion {
        #[arg(value_enum, default_value_t = Shell::Bash)]
        shell: Shell,
    },
}

/// Parses the command line, runs the selected command and returns its exit code.
#[must_use]
pub fn run() -> ExitCode {
    #[cfg(windows)]
    if let Some(ended) = command::sandbox::launched() {
        launcher_exit(ended);
    }
    let cli = Cli::parse();
    #[cfg(windows)]
    if let Err(error) = command::contain() {
        let _ = writeln!(
            io::stderr().lock(),
            "openclank: Windows wouldn't put OpenClank in a job that ends its commands with it: {error}"
        );
        return ExitCode::FAILURE;
    }
    let opening = cli.opening();
    let flags = interactive::Flags {
        mode: cli.mode,
        model: cli.model.clone(),
        no_sandbox: cli.no_sandbox,
        remote: cli.remote,
    };
    if opening != Opening::New {
        // A session to resume was set up already, so a missing
        // configuration is the error the launch reports, not a setup.
        return match bare(Streams::now(), true) {
            Bare::Session => interactive::main(opening, &flags),
            Bare::Setup | Bare::NeedsTerminal => needs_terminal(),
        };
    }
    match cli.command {
        Some(Commands::Exec(args)) => exec::main(&args),
        Some(Commands::Doctor) => doctor::main(),
        Some(Commands::Setup) => setup::main(setup::Then::Exit),
        Some(Commands::Models { action }) => models::main(&action),
        Some(Commands::Mcp { action }) => servers::main(&action),
        Some(Commands::Relay(args)) => relay::main(&args),
        Some(Commands::Remote { action }) => remote::main(&action),
        Some(Commands::Completion { shell }) => completion(shell),
        None => match bare(Streams::now(), configured() || echo(cli.model.as_deref())) {
            Bare::Setup => first_run(&flags),
            Bare::Session => interactive::main(Opening::New, &flags),
            Bare::NeedsTerminal => needs_terminal(),
        },
    }
}

/// Ends the sandbox's launcher as its command `ended`: with the command's
/// exit code, or 1 after saying why it couldn't run.
#[cfg(windows)]
#[expect(
    clippy::exit,
    reason = "a Windows exit code has 32 bits, which ExitCode can't hold"
)]
fn launcher_exit(ended: Result<i32, String>) -> ! {
    let code = ended.unwrap_or_else(|why| {
        // Best effort: the command's output pipe may be gone.
        let _ = writeln!(io::stderr().lock(), "openclank: the sandbox: {why}");
        1
    });
    std::process::exit(code)
}

/// Prints `shell`'s completion script on standard output.
fn completion(shell: Shell) -> ExitCode {
    // Generated whole first, since clap_complete panics on a failed write,
    // such as to a reader that has gone.
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut Cli::command(), "openclank", &mut script);
    match io::stdout().lock().write_all(&script) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Says that the interactive session needs a terminal, and fails.
fn needs_terminal() -> ExitCode {
    // A silent exit would read as success; the message is best effort
    // because stderr may be closed.
    let _ = writeln!(
        io::stderr().lock(),
        "openclank: the interactive session needs a terminal; use `openclank exec`"
    );
    ExitCode::FAILURE
}

impl Cli {
    const fn opening(&self) -> Opening {
        match (self.resume, self.continue_session) {
            (Some(id), _) => Opening::Resume(id),
            (None, true) => Opening::Continue,
            (None, false) => Opening::New,
        }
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

/// What `openclank` with no subcommand does.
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

/// The first `openclank` at a terminal: setup, then the session it set up in
/// this directory, as other coding assistants open one after their first
/// sign-in, as `flags` set it.
fn first_run(flags: &interactive::Flags) -> ExitCode {
    set_up_then_open(
        || setup::main(setup::Then::OpenSession),
        || bare(Streams::now(), configured()),
        || interactive::main(Opening::New, flags),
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

/// Whether the model `flag` names, or else the model variable, is the
/// built-in echo, which needs no setup.
fn echo(flag: Option<&str>) -> bool {
    let chosen = match flag {
        Some(text) => text.parse().ok(),
        None => config::model_variable().ok().flatten(),
    };
    chosen.is_some_and(|model| connect::is_echo(&model))
}

/// Whether a configuration file exists where one is looked for.
fn configured() -> bool {
    paths::config_dir().is_some_and(|dir| dir.join(config::FILE).exists())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::process::ExitCode;

    use super::{Bare, Cli, Opening, Streams, bare, echo, set_up_then_open};
    use clap::Parser as _;

    const fn streams(input: bool, output: bool) -> Streams {
        Streams { input, output }
    }

    #[test]
    fn resume_flags_select_only_bare_invocations() {
        let id = "019a6d0e-7c00-7000-8000-000000000001";
        let cli = Cli::try_parse_from(["openclank", "--resume", id]).unwrap();
        assert_eq!(cli.opening(), Opening::Resume(id.parse().unwrap()));
        let cli = Cli::try_parse_from(["openclank", "--continue"]).unwrap();
        assert_eq!(cli.opening(), Opening::Continue);
        assert_eq!(
            Cli::try_parse_from(["openclank"]).unwrap().opening(),
            Opening::New
        );
        assert!(Cli::try_parse_from(["openclank", "--resume"]).is_err());
        assert!(Cli::try_parse_from(["openclank", "--resume", "not-an-id"]).is_err());
        assert!(Cli::try_parse_from(["openclank", "--resume", id, "--continue"]).is_err());
        for command in ["exec", "doctor", "setup"] {
            assert!(Cli::try_parse_from(["openclank", "--resume", id, command]).is_err());
            assert!(Cli::try_parse_from(["openclank", "--continue", command]).is_err());
        }
    }

    #[test]
    fn mcp_add_takes_its_command_after_a_double_dash() {
        let words = [
            "openclank",
            "mcp",
            "add",
            "files",
            "--env",
            "ROOT=/tmp",
            "--",
            "npx",
            "-y",
            "server",
        ];
        assert!(Cli::try_parse_from(words).is_ok());
        assert!(Cli::try_parse_from(["openclank", "mcp", "add", "files"]).is_err());
        assert!(Cli::try_parse_from(["openclank", "mcp", "list"]).is_ok());
        assert!(Cli::try_parse_from(["openclank", "mcp", "remove", "files"]).is_ok());
    }

    #[test]
    fn a_bare_openclank_sets_up_first_then_opens_the_session_at_a_terminal() {
        assert_eq!(bare(streams(true, true), false), Bare::Setup);
        // Setup asks on standard input, so it runs even when output is piped.
        assert_eq!(bare(streams(true, false), false), Bare::Setup);
        assert_eq!(bare(streams(true, true), true), Bare::Session);
        assert_eq!(bare(streams(true, false), true), Bare::NeedsTerminal);
        assert_eq!(bare(streams(false, true), true), Bare::NeedsTerminal);
        assert_eq!(bare(streams(false, true), false), Bare::NeedsTerminal);
    }

    #[test]
    fn the_echo_needs_no_setup_and_any_other_model_does() {
        assert!(echo(Some("echo/echo")));
        assert!(!echo(Some("openrouter/openai/gpt-5")));
        assert!(!echo(Some("not a model")));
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
mod application_demo;
