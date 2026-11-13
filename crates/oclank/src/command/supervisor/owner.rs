//! The dedicated owner retires group signalling on reap or lost membership and contains only after reap. Its caller keeps SIGCHLD waitable and uses one waiter for all children.

use std::io;
use std::process::ExitStatus;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::unistd::Pid;
use rustix::process::Signal;

use super::contain::{self, ContainmentError};
use super::error::{Cause, Cleanup, CleanupError, Stage};
use super::escalation::{Escalation, EscalationError};
use super::launch::Process;

/// The native operations whose interruptions and failures affect ownership.
pub(super) trait System {
    /// Samples monotonic time for the bounded cleanup loop.
    fn now(&self) -> Instant {
        Instant::now()
    }

    /// Verifies the owned command's membership without consuming its exit.
    fn member(&mut self) -> Result<(), Errno>;
    /// Signals only the group whose unreaped leader belongs to this owner.
    fn signal(&mut self, signal: Signal) -> rustix::io::Result<()>;
    /// Consumes the owned command's exit, preserving interruptions for retry.
    fn wait(&mut self) -> io::Result<Option<ExitStatus>>;
    /// Closes remaining input and marks abandoned streams failed without erasing counts.
    fn abandon(&mut self);
}

impl System for Process {
    fn member(&mut self) -> Result<(), Errno> {
        let raw = i32::try_from(self.child.id()).map_err(|_| Errno::EINVAL)?;
        contain::membership(Pid::from_raw(raw))
    }

    fn signal(&mut self, signal: Signal) -> rustix::io::Result<()> {
        rustix::process::kill_process_group(self.group, signal)
    }

    fn wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    fn abandon(&mut self) {
        self.input = None;
        self.stdout.abandon();
        self.stderr.abandon();
    }
}

/// A lost kernel child identity can never become a signal target again.
#[derive(Clone, Copy, Debug)]
enum State {
    Running,
    Reaped(ExitStatus),
    Lost(Cause),
}

/// Owns lifecycle decisions until command reaping and containment finish.
pub(super) struct Owner<S = Process> {
    state: State,
    stopping: Escalation,
    containment: Option<Result<(), ContainmentError>>,
    uncertainty: Option<CleanupError>,
    system: S,
}

impl Owner {
    /// Takes a newly spawned helper; the dedicated caller exclusively owns waitable children.
    pub(super) const fn new(process: Process) -> Self {
        Self::with_system(process)
    }

    /// Borrows the retained helper and its parent pipes without transferring cleanup ownership.
    pub(super) const fn process(&self) -> &Process {
        &self.system
    }

    /// Borrows pipes for delivery and draining while keeping the helper in this owner.
    pub(super) const fn process_mut(&mut self) -> &mut Process {
        &mut self.system
    }
}

impl<S: System> Owner<S> {
    /// Installs the process boundary before any fallible lifecycle operation.
    const fn with_system(system: S) -> Self {
        Self {
            state: State::Running,
            stopping: Escalation::Idle,
            containment: None,
            uncertainty: None,
            system,
        }
    }

    /// The command's consumed exit, absent while running or after identity loss.
    pub(super) const fn status(&self) -> Option<ExitStatus> {
        match self.state {
            State::Reaped(status) => Some(status),
            State::Running | State::Lost(_) => None,
        }
    }

    /// Distinguishes a live wait identity from a consumed or permanently lost one.
    const fn unreaped(&self) -> Result<bool, Cause> {
        match self.state {
            State::Running => Ok(true),
            State::Reaped(_) => Ok(false),
            State::Lost(cause) => Err(cause),
        }
    }

    /// Starts the first stop only while the command remains an unreaped child.
    ///
    /// # Errors
    ///
    /// Returns a lost child identity or an unrepresentable escalation deadline.
    pub(super) fn stop(&mut self, now: Instant) -> Result<bool, Cause> {
        if !self.unreaped()? {
            return Ok(false);
        }
        self.stopping.stop(now).map_err(escalation_cause)
    }

    /// The next grace or reap deadline, absent until a stop is requested.
    pub(super) const fn deadline(&self) -> Option<Instant> {
        self.stopping.deadline()
    }

    /// Attempts an eligible signal after immediate kernel membership confirmation.
    ///
    /// # Errors
    ///
    /// Returns an exhausted reap window or a nonretryable membership or signalling failure.
    pub(super) fn advance_stop(&mut self, now: Instant) -> Result<(), Cause> {
        if !self.unreaped()? {
            return Ok(());
        }
        if let Some(signal) = self.stopping.poll(now).map_err(escalation_cause)?
            && self.signal(signal)?
        {
            self.stopping.sent();
        }
        Ok(())
    }

    /// Consumes command exit once, leaving an interrupted wait pending for retry.
    ///
    /// # Errors
    ///
    /// Returns a child-wait failure without claiming a reap; ECHILD retires the identity.
    pub(super) fn poll_wait(&mut self) -> Result<(), Cause> {
        if self.unreaped()? {
            match self.system.wait() {
                Ok(Some(status)) => self.state = State::Reaped(status),
                Ok(None) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    let cause = Cause::io(Stage::Wait, &error);
                    if error.raw_os_error() == Some(libc::ECHILD) {
                        self.state = State::Lost(cause);
                    }
                    return Err(cause);
                }
            }
        }
        Ok(())
    }

    /// Contains only after command reap, retaining the first result including uncertainty.
    pub(super) fn contain(
        &mut self,
        containment: &mut impl FnMut() -> Result<(), ContainmentError>,
    ) -> Option<Result<(), ContainmentError>> {
        self.status()?;
        Some(*self.containment.get_or_insert_with(containment))
    }

    /// Abandons remaining input and bounds termination, reap and subsequent containment.
    pub(super) fn cleanup(
        &mut self,
        containment: &mut impl FnMut() -> Result<(), ContainmentError>,
    ) -> Cleanup {
        self.system.abandon();
        if let Err(cause) = self.stop(self.system.now()) {
            self.uncertainty.get_or_insert(CleanupError::Cause(cause));
            return self.account(None);
        }
        loop {
            let exhausted = match self.advance_stop(self.system.now()) {
                Ok(()) => false,
                Err(cause) => {
                    self.uncertainty.get_or_insert(CleanupError::Cause(cause));
                    matches!(
                        cause,
                        Cause::Timeout | Cause::Io(Stage::Wait, io::ErrorKind::TimedOut)
                    )
                }
            };
            if let Err(cause) = self.poll_wait() {
                self.uncertainty.get_or_insert(CleanupError::Cause(cause));
            }
            if self.status().is_some() {
                let result = self.contain(containment);
                return self.account(result);
            }
            if exhausted || matches!(self.state, State::Lost(_)) {
                return self.account(None);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Keeps earlier cleanup failures unknown even after an empty containment proof.
    const fn account(&self, containment: Option<Result<(), ContainmentError>>) -> Cleanup {
        if let Some(error) = self.uncertainty {
            return Cleanup::Unknown(error);
        }
        match containment {
            Some(Ok(())) => Cleanup::Empty,
            Some(Err(error)) => Cleanup::Unknown(CleanupError::Containment(error)),
            None => Cleanup::Unknown(CleanupError::TimedOut),
        }
    }

    /// No wait occurs between membership confirmation and group signalling.
    fn signal(&mut self, signal: Signal) -> Result<bool, Cause> {
        match self.system.member() {
            Ok(()) => {}
            Err(Errno::EINTR) => return Ok(false),
            Err(error) => {
                let cause = Cause::io(Stage::Signal, &error.into());
                if error == Errno::ECHILD {
                    self.state = State::Lost(cause);
                }
                return Err(cause);
            }
        }
        match self.system.signal(signal) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(true),
            Err(rustix::io::Errno::INTR) => Ok(false),
            Err(error) => Err(Cause::io(Stage::Signal, &error.into())),
        }
    }
}

/// Maps deadline failures to the existing native diagnostic stages.
const fn escalation_cause(error: EscalationError) -> Cause {
    match error {
        EscalationError::DeadlineOverflow => Cause::Timeout,
        EscalationError::Expired => Cause::Io(Stage::Wait, io::ErrorKind::TimedOut),
    }
}

#[cfg(test)]
mod tests;
