//! The process adapter a session runs commands through: it prepares the
//! shell, the environment and the timeout, and runs the command once its
//! intent is synced.

use std::io::ErrorKind;
use std::time::Duration;

use super::{ShellCall, Stop, Stopped};
use crate::capture::{CaptureContext, CaptureError, PreparedCapture};
use crate::record::{ContentHash, ErrorInfo, Exit, ProcessIdentity, ProcessOutcome, ToolStatus};

/// Runs commands for a session, configured when it starts.
pub trait CommandBackend: Send + Sync {
    /// Prepares `call` to run: the shell, its environment and its timeout.
    ///
    /// # Errors
    /// Returns a failure before anything runs.
    fn prepare(
        &self,
        call: &ShellCall,
        stop: &Stop,
    ) -> Result<Box<dyn PreparedCommand>, CommandFailure>;
}

/// One command, ready to run.
pub trait PreparedCommand: Send {
    /// How long the command may run.
    fn timeout(&self) -> Duration;

    /// The hash of the environment the command gets, which its intent
    /// records.
    fn env_policy(&self) -> &ContentHash;

    /// Runs the command, once its intent is synced. `started` must
    /// acknowledge that the process's record was written before output is
    /// taken. Returning success proves the supervisor was reaped.
    ///
    /// # Errors
    /// Returns a pre-spawn failure, caller abandonment after cleanup, or an unreaped failure.
    fn run(
        self: Box<Self>,
        context: &CaptureContext,
        stop: &Stop,
        started: &mut dyn FnMut(ProcessIdentity, u32) -> bool,
    ) -> Result<ReleasedCommand, CommandFailure>;
}

/// An adapter's account and deferred streams, available only after its native supervisor reap.
pub struct ReleasedCommand {
    pub status: ToolStatus,
    pub error: Option<ErrorInfo>,
    pub message: String,
    pub exit: Option<Exit>,
    pub process: ProcessOutcome,
    pub duration: Duration,
    pub stdout: Result<PreparedCapture, CaptureError>,
    pub stderr: Result<PreparedCapture, CaptureError>,
}

/// Execution failures distinguish pre-spawn settlement from an unreaped supervisor halt.
#[derive(Debug, thiserror::Error)]
pub enum CommandFailure {
    #[error(transparent)]
    Stopped(#[from] Stopped),
    #[error("{0}")]
    Preparation(String),
    #[error("supervisor creation failed: {0:?}")]
    Spawn(ErrorKind),
    #[error("{0:?}")]
    Wait(ErrorKind),
    #[error("no exit after the kill")]
    NoExitAfterKill,
    #[error("the command worker stopped accepting process identity")]
    Abandoned,
}
