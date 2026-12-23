//! The process adapter a session runs commands through. The adapter runs a
//! command to its end, or stops it, and passes its combined output on as it
//! arrives.

use std::io;
use std::path::PathBuf;

use serde::Serialize;

use super::{ShellCall, Stop, Stopped};
use crate::permissions::ModeChoice;
use crate::record::{Exit, Sandbox};

/// Runs commands for a session, configured when it starts.
pub trait CommandBackend: Send + Sync {
    /// Runs `call` in the workspace, in the sandbox or outside as `sandbox`
    /// says, and returns how it exited, passing its standard output and
    /// error, interleaved as they arrive, to `output`.
    ///
    /// # Errors
    ///
    /// Returns [`CommandError::Stopped`] once `stop` fires, after the command
    /// was stopped, and the other variants when
    /// the command could not start or its end could not be confirmed.
    fn run(
        &self,
        call: &ShellCall,
        sandbox: Sandbox,
        stop: &Stop,
        output: &mut dyn FnMut(&[u8]),
    ) -> Result<Exit, CommandError>;

    /// The program a command naming `program` would run: `program` in the
    /// first directory on the commands' `PATH` that holds it as an
    /// executable, a relative directory taken from the workspace; `None`
    /// when no directory holds it.
    fn locate(&self, program: &str) -> Option<PathBuf>;

    /// How auto runs the next command it doesn't ask about, starting the
    /// sandbox if it's on and hasn't started.
    ///
    /// # Errors
    ///
    /// Returns why the sandbox can't start, in words for the user.
    fn auto(&self) -> Result<AutoRuns, String>;

    /// Turns the sandbox off for auto without it and on for every other
    /// `choice`, from the next command on, and returns how auto runs
    /// commands then. Only auto starts the sandbox, before it's on.
    ///
    /// # Errors
    ///
    /// Returns why auto's sandbox can't start here, in words for the user;
    /// nothing changes then. No other choice is refused.
    fn switch(&self, choice: ModeChoice) -> Result<AutoRuns, String>;

    /// Whether sandboxed commands share your network, from the next one on;
    /// returns how auto runs commands then, which stays as you while the
    /// sandbox is off.
    fn set_network(&self, network: bool) -> AutoRuns;

    /// The shell every command runs in.
    fn shell(&self) -> Shell;
}

/// The shell a backend runs commands in, which decides how the `shell` tool
/// describes itself and how a command is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    /// bash, found on the `PATH`.
    Bash,
    /// `/bin/sh`, where there is no bash.
    Sh,
    /// PowerShell 7, `pwsh`.
    PowerShell,
    /// Windows PowerShell 5.1, which has no `&&` or `||`.
    WindowsPowerShell,
}

/// How auto runs the commands it doesn't ask about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoRuns {
    /// In the sandbox.
    #[default]
    Sandboxed,
    /// In the sandbox, with the network, since your configuration turns it
    /// on.
    SandboxedWithNetwork,
    /// As you, since you turned the sandbox off.
    Unsandboxed,
}

/// Why a command has no exit status.
#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    /// Cancelled or timed out; it was stopped.
    #[error(transparent)]
    Stopped(#[from] Stopped),
    /// Nothing ran.
    #[error("the command could not start: {0}")]
    Start(#[source] io::Error),
    /// Nothing ran, for a reason the adapter words in full, which the
    /// result shows as it is.
    #[error("{0}")]
    NotRun(String),
    /// The adapter lost track of the command; a process it started may still
    /// be running.
    #[error(
        "the command's end could not be confirmed ({0}); a process it started may still be running"
    )]
    Unconfirmed(String),
}
