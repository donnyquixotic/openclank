//! The process adapter a session runs commands through. The adapter runs a
//! command to its end, or stops it, and passes its combined output on as it
//! arrives.

use std::io;
use std::path::PathBuf;

use serde::Serialize;

use super::{ShellCall, Stop, Stopped};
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

    /// Whether auto may start here, and how it runs the commands it
    /// doesn't ask about; the same answer for the whole session but for
    /// what [`CommandBackend::set_network`], [`CommandBackend::drop_sandbox`]
    /// and [`CommandBackend::restore_sandbox`] change.
    ///
    /// # Errors
    ///
    /// Returns why auto can't start, in words for the user.
    fn auto(&self) -> Result<AutoRuns, String>;

    /// Turns the sandbox off: from the next command on, auto runs commands
    /// as you.
    ///
    /// # Errors
    ///
    /// Returns why auto can't start here, in words for the user; the
    /// sandbox stays as it was.
    fn drop_sandbox(&self) -> Result<(), String>;

    /// Turns the sandbox back on if it's off, from the next command on, and
    /// says how auto runs commands then.
    ///
    /// # Errors
    ///
    /// Returns why the sandbox can't start, in words for the user; it stays
    /// off.
    fn restore_sandbox(&self) -> Result<AutoRuns, String>;

    /// Whether sandboxed commands share your network, from the next one on;
    /// nothing changes when auto runs commands without the sandbox.
    fn set_network(&self, network: bool);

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
