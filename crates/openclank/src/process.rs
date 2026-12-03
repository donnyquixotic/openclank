//! A program OpenClank starts beside a session, an MCP server or one of your
//! hooks: in its own process group on Linux and macOS, its own job on
//! Windows, with its pipes, and ended with everything it started.

use std::io;
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus};
use std::thread;
use std::time::Duration;

/// How long a stopped program has between its interrupt, or its input
/// closing on Windows, and the kill.
const GRACE: Duration = Duration::from_millis(50);

/// How often an ending on Windows checks the program has gone.
#[cfg(windows)]
const POLL: Duration = Duration::from_millis(20);

/// A started program's process.
#[cfg(unix)]
pub(crate) type Process = std::process::Child;

/// A started program's process, in its own job.
#[cfg(windows)]
pub(crate) type Process = Box<dyn process_wrap::std::ChildWrapper>;

/// The pipes `command` asked for, taken from the started program.
pub(crate) struct Pipes {
    pub(crate) input: Option<ChildStdin>,
    pub(crate) output: Option<ChildStdout>,
    pub(crate) errors: Option<ChildStderr>,
}

/// Starts `command` in its own process group, with the pipes it set.
///
/// # Errors
///
/// Returns why it couldn't start.
#[cfg(unix)]
pub(crate) fn spawn(mut command: Command) -> io::Result<(Process, Pipes)> {
    use std::os::unix::process::CommandExt as _;
    let mut child = command.process_group(0).spawn()?;
    let pipes = Pipes {
        input: child.stdin.take(),
        output: child.stdout.take(),
        errors: child.stderr.take(),
    };
    Ok((child, pipes))
}

/// Starts `command` in its own job, with the pipes it set.
///
/// # Errors
///
/// Returns why it couldn't start.
#[cfg(windows)]
pub(crate) fn spawn(command: Command) -> io::Result<(Process, Pipes)> {
    use process_wrap::std::{CommandWrap, JobObject};
    let mut child = CommandWrap::from(command).wrap(JobObject).spawn()?;
    let pipes = Pipes {
        input: child.stdin().take(),
        output: child.stdout().take(),
        errors: child.stderr().take(),
    };
    Ok((child, pipes))
}

/// The program's exit status once it has exited, whatever it left running.
///
/// # Errors
///
/// Returns why Windows or the system couldn't say.
#[cfg(unix)]
pub(crate) fn exited(child: &mut Process) -> io::Result<Option<ExitStatus>> {
    child.try_wait()
}

/// The program's exit status once it has exited, whatever it left running
/// in its job: the job's own wait is for every process in it.
///
/// # Errors
///
/// Returns why Windows couldn't say.
#[cfg(windows)]
pub(crate) fn exited(child: &mut Process) -> io::Result<Option<ExitStatus>> {
    child.inner_mut().try_wait()
}

/// Interrupts the program's group, kills it [`GRACE`] later and reaps it;
/// once the program has exited, what it left in its group is killed at
/// once.
#[cfg(unix)]
pub(crate) fn end(child: &mut Process) {
    use rustix::process::{Pid, Signal, kill_process_group};
    if let Some(group) = Pid::from_raw(i32::try_from(child.id()).unwrap_or(0)) {
        if matches!(child.try_wait(), Ok(None)) {
            kill_process_group(group, Signal::INT).ok();
            thread::sleep(GRACE);
        }
        kill_process_group(group, Signal::KILL).ok();
    }
    child.wait().ok();
}

/// Ends everything in the program's job [`GRACE`] after its input closed,
/// or at once when it has exited, and waits for the program.
#[cfg(windows)]
pub(crate) fn end(child: &mut Process) {
    if matches!(exited(child), Ok(None)) {
        thread::sleep(GRACE);
    }
    if child.start_kill().is_ok() {
        while matches!(exited(child), Ok(None)) {
            thread::sleep(POLL);
        }
    }
}
