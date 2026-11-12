//! Procfs child candidates and nonreaping kernel membership inspection for Linux supervisors.

use std::io;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::wait::{Id, WaitPidFlag, waitid};
use nix::unistd::Pid;

mod proc;

const BUDGET: Duration = Duration::from_secs(2);

/// An incomplete observation cannot establish that a child tree is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum ContainmentError {
    #[error("process containment timed out")]
    TimedOut,
    #[error("process discovery failed ({0:?})")]
    Proc(io::ErrorKind),
    #[error("invalid process status")]
    InvalidStat,
}

fn check_deadline(now: Instant, deadline: Instant) -> Result<(), ContainmentError> {
    if now >= deadline {
        Err(ContainmentError::TimedOut)
    } else {
        Ok(())
    }
}

fn membership(pid: Pid) -> Result<(), Errno> {
    signal_target(pid)?;
    waitid(
        Id::Pid(pid),
        WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
    )
    .map(|_| ())
}

fn signal_target(pid: Pid) -> Result<rustix::process::Pid, Errno> {
    if pid.as_raw() <= 0 {
        return Err(Errno::EINVAL);
    }
    rustix::process::Pid::from_raw(pid.as_raw()).ok_or(Errno::EINVAL)
}

#[cfg(test)]
mod tests;
