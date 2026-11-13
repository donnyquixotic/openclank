//! Containment drains adopted children, discovers procfs candidates and confirms kernel child
//! membership before signalling, retaining uncertainty until both emptiness proofs succeed.

use std::io;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid, waitpid};
use nix::unistd::{Pid, getpid};

mod proc;

const BUDGET: Duration = Duration::from_secs(2);

/// A failed proof means ownership is unknown, even when a later pass finds no children.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum ContainmentError {
    #[error("process containment timed out")]
    TimedOut,
    #[error("process discovery failed ({0:?})")]
    Proc(io::ErrorKind),
    #[error("invalid process status")]
    InvalidStat,
    #[error("child wait failed ({0})")]
    Wait(Errno),
    #[error("child signal failed ({0})")]
    Kill(Errno),
    #[error("child membership query failed ({0})")]
    Membership(Errno),
}

/// Proves the dedicated subreaper has no remaining children within two seconds.
///
/// The command child has already been reaped. The caller has no unrelated children, competing
/// waiter or automatic child reaping; no child is reaped between PPID discovery and signalling.
///
/// # Errors
///
/// Timeout, discovery, wait or kill failure means ownership remains unknown. Failed launch cleanup
/// must not be turned into a launch-error report that implies known ownership.
pub(super) fn contain_descendants() -> Result<(), ContainmentError> {
    contain(&mut Native { pid: getpid() })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    Changed,
    Running,
    Empty,
}

trait System {
    fn now(&self) -> Instant;
    fn wait(&mut self) -> Result<Wait, Errno>;
    fn children(&mut self, deadline: Instant) -> Result<Vec<Pid>, ContainmentError>;
    fn member(&mut self, pid: Pid) -> Result<(), Errno>;
    fn kill(&mut self, pid: Pid) -> Result<(), Errno>;
}

fn check_deadline(now: Instant, deadline: Instant) -> Result<(), ContainmentError> {
    if now >= deadline {
        Err(ContainmentError::TimedOut)
    } else {
        Ok(())
    }
}

fn contain(system: &mut impl System) -> Result<(), ContainmentError> {
    let deadline = system.now() + BUDGET;
    let mut failure = None;
    loop {
        check_deadline(system.now(), deadline)?;
        let no_children = match reap(system, deadline) {
            Ok(empty) => empty,
            Err(ContainmentError::TimedOut) => return Err(ContainmentError::TimedOut),
            Err(error) => {
                failure.get_or_insert(error);
                false
            }
        };
        check_deadline(system.now(), deadline)?;
        match system.children(deadline) {
            Ok(children) => {
                let empty = children.is_empty();
                for child in children {
                    match signal_child(system, child, deadline) {
                        Ok(()) => {}
                        Err(ContainmentError::TimedOut) => return Err(ContainmentError::TimedOut),
                        Err(error) => {
                            failure.get_or_insert(error);
                        }
                    }
                }
                check_deadline(system.now(), deadline)?;
                if no_children && empty {
                    return failure.map_or(Ok(()), Err);
                }
            }
            Err(ContainmentError::TimedOut) => return Err(ContainmentError::TimedOut),
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
        let remaining = deadline.saturating_duration_since(system.now());
        std::thread::sleep(remaining.min(Duration::from_millis(1)));
    }
}

fn signal_child(
    system: &mut impl System,
    pid: Pid,
    deadline: Instant,
) -> Result<(), ContainmentError> {
    loop {
        check_deadline(system.now(), deadline)?;
        match system.member(pid) {
            Ok(()) => break,
            Err(Errno::EINTR) => {}
            Err(error) => return Err(ContainmentError::Membership(error)),
        }
    }
    check_deadline(system.now(), deadline)?;
    match system.kill(pid) {
        Ok(()) | Err(Errno::ESRCH) => Ok(()),
        Err(error) => Err(ContainmentError::Kill(error)),
    }
}

fn reap(system: &mut impl System, deadline: Instant) -> Result<bool, ContainmentError> {
    loop {
        check_deadline(system.now(), deadline)?;
        match system.wait() {
            Ok(Wait::Changed) | Err(Errno::EINTR) => {}
            Ok(Wait::Running) => return Ok(false),
            Ok(Wait::Empty) => return Ok(true),
            Err(error) => return Err(ContainmentError::Wait(error)),
        }
    }
}

struct Native {
    pid: Pid,
}

impl System for Native {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn wait(&mut self) -> Result<Wait, Errno> {
        wait_state(waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)))
    }

    fn children(&mut self, deadline: Instant) -> Result<Vec<Pid>, ContainmentError> {
        proc::children(
            std::path::Path::new("/proc"),
            self.pid,
            deadline,
            Instant::now,
        )
    }

    fn member(&mut self, pid: Pid) -> Result<(), Errno> {
        membership(pid)
    }

    fn kill(&mut self, pid: Pid) -> Result<(), Errno> {
        let pid = signal_target(pid)?;
        rustix::process::kill_process(pid, rustix::process::Signal::KILL)
            .map_err(|error| Errno::from_raw(error.raw_os_error()))
    }
}

const fn wait_state(result: Result<WaitStatus, Errno>) -> Result<Wait, Errno> {
    match result {
        Err(Errno::ECHILD) => Ok(Wait::Empty),
        Err(error) => Err(error),
        Ok(WaitStatus::StillAlive) => Ok(Wait::Running),
        Ok(
            WaitStatus::Exited(..)
            | WaitStatus::Signaled(..)
            | WaitStatus::Stopped(..)
            | WaitStatus::Continued(..)
            | WaitStatus::PtraceEvent(..)
            | WaitStatus::PtraceSyscall(..),
        ) => Ok(Wait::Changed),
    }
}

/// Confirms one positive caller-coordinate child without consuming its exit.
///
/// # Errors
///
/// Returns an invalid target, a nonchild or the kernel query failure.
pub(super) fn membership(pid: Pid) -> Result<(), Errno> {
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
