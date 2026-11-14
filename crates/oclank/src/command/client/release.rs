//! Only a consumed supervisor exit releases an operation; failed waits permanently retire its identity.

use std::io;
use std::process::Child;
use std::task::Poll;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(10);

/// Failure to consume the engine's own supervisor exit; no command outcome is permitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum Unreaped {
    #[error("{0:?}")]
    Wait(io::ErrorKind),
    #[error("no exit after the kill")]
    NoExitAfterKill,
}

/// The native child boundary also permits deterministic interruption and deadline tests.
pub(super) trait Process {
    fn try_wait(&mut self) -> io::Result<bool>;
    fn kill(&mut self) -> io::Result<()>;
}

impl Process for Child {
    fn try_wait(&mut self) -> io::Result<bool> {
        Self::try_wait(self).map(|status| status.is_some())
    }

    fn kill(&mut self) -> io::Result<()> {
        Self::kill(self)
    }
}

#[derive(Clone, Copy)]
enum State {
    Running,
    Waiting(Instant),
    KillRequested,
    Killing(Instant),
    Killed(Instant),
    Reaped,
    Lost(Unreaped),
}

/// Retains one supervisor child through terminal reporting or lost-channel cleanup.
pub(super) struct Owner<P> {
    process: P,
    state: State,
}

impl<P: Process> Owner<P> {
    pub(super) const fn new(process: P) -> Self {
        Self {
            process,
            state: State::Running,
        }
    }

    /// Starts the first wait once, after terminal reporting or requested shutdown.
    pub(super) const fn terminal(&mut self, now: Instant) {
        if matches!(self.state, State::Running) {
            self.state = State::Waiting(now);
        }
    }

    /// Requests immediate cleanup without restarting any existing kill/reap window.
    pub(super) const fn lost(&mut self) {
        if matches!(self.state, State::Running | State::Waiting(_)) {
            self.state = State::KillRequested;
        }
    }

    /// Attempts bounded nonblocking progress; readiness means a consumed exit, not a terminal frame.
    ///
    /// # Errors
    ///
    /// Returns a permanent wait failure or expiry of the first kill-attempt window.
    /// Either permanently forbids further waits and signals through this owner.
    pub(super) fn poll(&mut self, now: Instant) -> Result<Poll<()>, Unreaped> {
        match self.state {
            State::Running => return Ok(Poll::Pending),
            State::Reaped => return Ok(Poll::Ready(())),
            State::Lost(cause) => return Err(cause),
            State::Killing(since) | State::Killed(since)
                if now.saturating_duration_since(since) >= WINDOW =>
            {
                return self.fail(Unreaped::NoExitAfterKill);
            }
            State::Waiting(_) | State::KillRequested | State::Killing(_) | State::Killed(_) => {}
        }
        match self.process.try_wait() {
            Ok(true) => {
                self.state = State::Reaped;
                return Ok(Poll::Ready(()));
            }
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return self.fail(Unreaped::Wait(error.kind())),
        }
        if let State::Waiting(since) = self.state
            && now.saturating_duration_since(since) >= WINDOW
        {
            self.state = State::KillRequested;
        }
        if matches!(self.state, State::KillRequested) {
            self.state = State::Killing(now);
        }
        if let State::Killing(since) = self.state {
            let result = self.process.kill();
            // A failed signal proves no exit; even a nonretryable failure still requires a reap.
            if !matches!(result, Err(error) if error.kind() == io::ErrorKind::Interrupted) {
                self.state = State::Killed(since);
            }
        }
        Ok(Poll::Pending)
    }

    const fn fail(&mut self, cause: Unreaped) -> Result<Poll<()>, Unreaped> {
        self.state = State::Lost(cause);
        Err(cause)
    }
}

#[cfg(test)]
impl<P> Owner<P> {
    /// Exercises this route's real release deadlines with unavailable observations and a virtual clock.
    pub(super) fn bounded_no_exit(&self) -> Result<Poll<()>, Unreaped> {
        struct Pending;
        impl Process for Pending {
            fn try_wait(&mut self) -> io::Result<bool> {
                Ok(false)
            }
            fn kill(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let start = Instant::now();
        let mut owner = Owner::new(Pending);
        if matches!(self.state, State::KillRequested) {
            owner.lost();
            assert_eq!(owner.poll(start)?, Poll::Pending);
            owner.poll(start + WINDOW)
        } else {
            assert!(matches!(self.state, State::Waiting(_)));
            owner.terminal(start);
            assert_eq!(owner.poll(start + WINDOW)?, Poll::Pending);
            owner.poll(start + WINDOW * 2)
        }
    }
}

#[cfg(test)]
mod tests;
