//! The process probe: whether a supervisor a crash left behind still runs,
//! and the only way to signal it.
//!
//! A pid alone names whatever process holds it now, so it is never
//! authority to signal. The probe opens a handle bound to the process that
//! holds the recorded pid, reads that pid's identity while the handle is
//! held, and compares it with the record. A match proves the handle refers to
//! the recorded supervisor: had the pid been reused, the identity read would
//! differ, or the handle would refer to a process that has since exited.
//! Only a handle bound this way can stop the supervisor, which then kills
//! and reaps its group. Without one, nothing is signalled.

use std::io;

use crate::record::ProcessIdentity;

/// Processes as the operating system shows them, through handles that stay
/// bound to one process even after its pid is reused.
///
/// On Linux a handle is a `pidfd`. A platform without such handles has no
/// way to signal safely and returns [`io::ErrorKind::Unsupported`].
pub trait Processes {
    /// Opens a handle to the process that holds `pid` now.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::Unsupported`] where the platform has no
    /// bound handles, [`io::ErrorKind::NotFound`] when no process holds the
    /// pid, and any other failure to open the handle.
    fn open(&self, pid: u32) -> io::Result<Box<dyn ProcessHandle>>;
}

/// A handle that refers to one process for as long as it is held.
pub trait ProcessHandle {
    /// The identity of the process that holds the handle's pid, read now.
    ///
    /// # Errors
    ///
    /// Returns the failure to read the start time or the boot id.
    fn identity(&self) -> io::Result<ProcessIdentity>;

    /// Asks the process the handle refers to, and nothing else, to stop.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::NotFound`] when that process has exited, in
    /// which case nothing was signalled, and any other failure to signal.
    fn stop(&self) -> io::Result<()>;
}

/// What the probe found for a recorded supervisor.
#[derive(Debug)]
pub enum Probe {
    /// The recorded supervisor runs, and this handle is bound to it.
    Running(BoundSupervisor),
    /// Nothing may be signalled; the user's only choices are done or failed.
    Unknown(Unbound),
}

/// Why a recorded supervisor's ownership is unknown.
#[derive(Debug)]
pub enum Unbound {
    /// The platform has no bound process handles.
    Unsupported,
    /// No process holds the recorded pid.
    Exited,
    /// Another process holds the recorded pid: it was reused, or the
    /// machine rebooted.
    Replaced,
    /// The handle could not be opened or the identity could not be read.
    Unreadable(io::Error),
}

/// A handle proved to refer to the recorded supervisor.
pub struct BoundSupervisor {
    handle: Box<dyn ProcessHandle>,
}

impl std::fmt::Debug for BoundSupervisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundSupervisor").finish_non_exhaustive()
    }
}

impl BoundSupervisor {
    /// Asks the supervisor to stop, through the handle that was verified.
    /// The supervisor kills and reaps its group.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::NotFound`] when the supervisor exited after
    /// the probe, in which case nothing was signalled, and any other failure
    /// to signal.
    pub fn stop(self) -> io::Result<()> {
        self.handle.stop()
    }
}

/// Probes the supervisor recorded as `recorded`.
#[must_use]
pub fn probe(processes: &dyn Processes, recorded: &ProcessIdentity) -> Probe {
    let handle = match processes.open(recorded.pid) {
        Ok(handle) => handle,
        Err(error) => return Probe::Unknown(unbound(error)),
    };
    match handle.identity() {
        Ok(found) if found == *recorded => Probe::Running(BoundSupervisor { handle }),
        Ok(_) => Probe::Unknown(Unbound::Replaced),
        Err(error) => Probe::Unknown(unbound(error)),
    }
}

fn unbound(error: io::Error) -> Unbound {
    match error.kind() {
        io::ErrorKind::Unsupported => Unbound::Unsupported,
        io::ErrorKind::NotFound => Unbound::Exited,
        _ => Unbound::Unreadable(error),
    }
}

#[cfg(test)]
mod tests;
