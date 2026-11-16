//! The engine's side of the supervisor: it starts one, passes the command's
//! output on as validated reports deliver it, and releases the supervisor's
//! account only after reaping it.

use std::io::ErrorKind;
use std::path::Path;

use oclank_core::tools::{Stop, Stopped};

use super::transport::{LaunchError, RunReport, SandboxSpec, TransportError};

mod io;
mod launch;
mod pump;
mod release;
mod reports;

/// What the reaped supervisor said about its command.
pub(crate) enum Account {
    Report(RunReport),
    LaunchError(LaunchError),
    /// The supervisor stopped without a terminal report.
    Lost,
}

/// Startup refusal or an unreaped supervisor.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Failure {
    #[error("command stopped before supervisor creation: {0:?}")]
    Stopped(Stopped),
    #[error("supervisor creation failed: {0:?}")]
    Spawn(ErrorKind),
    #[error("supervisor descriptor mapping failed")]
    Mapping,
    #[error(transparent)]
    Spec(TransportError),
    #[error("{0:?}")]
    Wait(ErrorKind),
    #[error("no exit after the kill")]
    NoExitAfterKill,
}

/// Runs `spec` under a new supervisor, passing the command's standard output
/// and error to `output` as they arrive.
///
/// # Errors
///
/// Returns a startup refusal before spawn, or an unreaped supervisor failure.
pub(crate) fn run(
    self_exe: &Path,
    spec: &SandboxSpec<'_>,
    stop: &Stop,
    output: &mut dyn FnMut(&[u8]),
) -> Result<Account, Failure> {
    let process = launch::spawn(self_exe, spec, stop)?;
    pump::Pump::new(process, output).drive(stop)
}

#[cfg(test)]
pub(super) mod tests;
