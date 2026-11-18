//! The process adapter a session runs commands through. The adapter runs a
//! command to its end, or stops it and everything it started, and passes
//! its combined output on as it arrives.

use std::path::PathBuf;

use super::{ShellCall, Stop, Stopped};
use crate::record::Exit;

/// Runs commands for a session, configured when it starts.
pub trait CommandBackend: Send + Sync {
    /// Runs `call` in the workspace and returns how it exited, passing its
    /// standard output and error, interleaved as they arrive, to `output`.
    ///
    /// # Errors
    ///
    /// Returns [`CommandError::Stopped`] once `stop` fires, after the command
    /// and everything it started were stopped, and the other variants when
    /// the command could not start or its end could not be confirmed.
    fn run(
        &self,
        call: &ShellCall,
        stop: &Stop,
        output: &mut dyn FnMut(&[u8]),
    ) -> Result<Exit, CommandError>;

    /// The program a command naming `program` would run: `program` in the
    /// first directory on the commands' `PATH` that holds it as an
    /// executable, a relative directory taken from the workspace; `None`
    /// when no directory holds it.
    fn locate(&self, program: &str) -> Option<PathBuf>;
}

/// Why a command has no exit status.
#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    /// Cancelled or timed out; it was stopped.
    #[error(transparent)]
    Stopped(#[from] Stopped),
    /// Nothing ran.
    #[error("the command could not start: {0}")]
    Start(#[source] std::io::Error),
    /// The adapter lost track of the command; a process it started may still
    /// be running.
    #[error(
        "the command's end could not be confirmed ({0}); a process it started may still be running"
    )]
    Unconfirmed(String),
}
