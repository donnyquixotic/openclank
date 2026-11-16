//! The engine owns its supervisor child through validated reports and bounded release.

use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use oclank_core::capture::{CaptureContext, CaptureError, PreparedCapture};
use oclank_core::record::ProcessIdentity;
use oclank_core::tools::{Stop, Stopped};

use super::transport::{Completion, LaunchError, RunReport, SandboxSpec, Started, TransportError};

mod capture;
mod io;
mod launch;
mod pump;
mod release;
mod reports;

/// Only the native child reap can produce this command account and its deferred captures.
pub(crate) struct Released {
    account: Account,
    stdout: Result<PreparedCapture, CaptureError>,
    stderr: Result<PreparedCapture, CaptureError>,
    duration: Duration,
}

/// Execution facts survive independent capture preparation or later publication failure.
pub(crate) enum Account {
    Report {
        pgid: u32,
        report: RunReport,
    },
    LaunchError(LaunchError),
    Lost {
        pgid: Option<u32>,
        completion: Completion,
    },
}

/// Startup refusal, caller abandonment or an actual unreaped-supervisor failure.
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
    #[error(transparent)]
    Capture(#[from] CaptureError),
    #[error("{0:?}")]
    Wait(ErrorKind),
    #[error("no exit after the kill")]
    NoExitAfterKill,
    #[error("the caller stopped accepting command events")]
    StartedRejected,
}

impl Released {
    /// Transfers execution facts and individually prepared streams only after supervisor release.
    pub(crate) fn into_parts(
        self,
    ) -> (
        Account,
        Result<PreparedCapture, CaptureError>,
        Result<PreparedCapture, CaptureError>,
        Duration,
    ) {
        (self.account, self.stdout, self.stderr, self.duration)
    }
}

/// Runs the native supervisor without publishing captures or writing session records.
///
/// `started` acknowledges durable acceptance of the identity and command group; false abandons
/// the operation and discards all capture after bounded supervisor cleanup.
///
/// # Errors
///
/// Returns a startup refusal before spawn, caller abandonment after cleanup, or an unreaped
/// supervisor failure. An unreaped failure carries no released account or prepared capture.
#[cfg(test)]
pub(crate) fn run(
    self_exe: &Path,
    spec: &SandboxSpec<'_>,
    context: &CaptureContext,
    stop: &Stop,
    started: impl FnMut(ProcessIdentity, Started) -> bool,
) -> Result<Released, Failure> {
    run_guarded(self_exe, spec, context, stop, || {}, started)
}

/// Reports the actual spawn before pumping reports; the engine holds publication until this hook.
pub(crate) fn run_guarded(
    self_exe: &Path,
    spec: &SandboxSpec<'_>,
    context: &CaptureContext,
    stop: &Stop,
    spawned: impl FnOnce(),
    started: impl FnMut(ProcessIdentity, Started) -> bool,
) -> Result<Released, Failure> {
    let streams = capture::Streams::new(context)?;
    let process = launch::spawn(self_exe, spec, stop)?;
    spawned();
    pump::Pump::new(process, streams).drive(stop, started)
}

#[cfg(test)]
pub(super) mod test_support;
#[cfg(test)]
pub(super) mod tests;
