//! The runner on Linux and macOS: the launched program runs in its own
//! process group with its standard output and error on one pipe. A stop
//! interrupts what the command started, then kills the group once the
//! program exits or the grace passes, reading output throughout; whatever
//! the program leaves running in its group when it exits is killed with it.

use std::io::{self, ErrorKind, PipeReader, Read as _};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use openclank_core::record::Exit;
use openclank_core::tools::Stop;
use openclank_core::tools::command::CommandError;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};

use super::super::environment::Environment;

/// How often a running command is checked for its stop and its exit.
const POLL: Duration = Duration::from_millis(10);

/// How long a stopped command has between the interrupt and the kill: long
/// enough for git to remove its lock file.
const GRACE: Duration = Duration::from_millis(50);

/// How often the shell is checked for its exit during the grace.
const GRACE_POLL: Duration = Duration::from_millis(1);

/// A command ready to start, and how a stop reaches what it starts.
pub(in crate::command) struct Launch {
    pub(in crate::command) command: Command,
    pub(in crate::command) reach: Reach,
}

/// How a stop's interrupt reaches the processes a command started.
#[derive(Clone, Copy)]
pub(in crate::command) enum Reach {
    /// The launched program's process group.
    Group,
    /// Every process in the PID namespace of the launched bubblewrap's
    /// child, which a signal to bubblewrap itself doesn't reach.
    #[cfg(target_os = "linux")]
    Namespace,
}

impl Launch {
    /// `shell -c command` in `workspace` with `environment`, reached by its
    /// process group.
    pub(in crate::command) fn plain(
        shell: &Path,
        command: &str,
        workspace: &Path,
        environment: &Environment,
    ) -> Self {
        let mut launched = Command::new(shell);
        launched
            .arg("-c")
            .arg(command)
            .current_dir(workspace)
            .env_clear()
            .envs(environment.variables());
        Self {
            command: launched,
            reach: Reach::Group,
        }
    }
}

/// Runs `launch` until its program exits and its output closes, or `stop`
/// fires.
///
/// # Errors
///
/// Returns [`CommandError::Stopped`] once the command was stopped,
/// [`CommandError::Start`] when nothing could start, and
/// [`CommandError::Unconfirmed`] when the program could not be waited for.
pub(in crate::command) fn run(
    launch: Launch,
    stop: &Stop,
    output: &mut dyn FnMut(&[u8]),
) -> Result<Exit, CommandError> {
    stop.check()?;
    let Launch { mut command, reach } = launch;
    let (mut reader, writer) = io::pipe().map_err(CommandError::Start)?;
    rustix::io::ioctl_fionbio(&reader, true).map_err(|error| CommandError::Start(error.into()))?;
    command
        .stdin(Stdio::null())
        .stdout(writer.try_clone().map_err(CommandError::Start)?)
        .stderr(writer)
        .process_group(0);
    let spawned = command.spawn();
    // The builder holds the pipe's write ends until it is dropped, so only
    // the command keeps the pipe open afterwards.
    drop(command);
    let mut child = spawned.map_err(CommandError::Start)?;
    let group = Pid::from_child(&child);
    let mut pipe = Pipe::Waiting;
    let mut exited = None;
    let mut stopping = None;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        if pipe != Pipe::Closed {
            pipe = read(&mut reader, &mut buffer, output);
        }
        if exited.is_none() {
            exited = child.try_wait().map_err(|error| unconfirmed(&error))?;
            // What the shell left running in its group goes with it.
            if exited.is_some() {
                signal(group, Signal::KILL)?;
            }
        }
        if stopping.is_none()
            && let Err(stopped) = stop.check()
        {
            let grace = if interrupt(reach, group)? {
                GRACE
            } else {
                Duration::ZERO
            };
            stopping = Some((stopped, Instant::now() + grace));
        }
        match stopping {
            Some((stopped, kill_at)) if exited.is_some() || Instant::now() >= kill_at => {
                signal(group, Signal::KILL)?;
                if exited.is_none() {
                    child.wait().map_err(|error| unconfirmed(&error))?;
                }
                drain(&mut reader, &mut buffer, output);
                return Err(stopped.into());
            }
            Some(_) => {}
            None => {
                if let (Pipe::Closed, Some(status)) = (pipe, exited) {
                    return exit(status);
                }
            }
        }
        if pipe != Pipe::Read {
            thread::sleep(if stopping.is_some() { GRACE_POLL } else { POLL });
        }
    }
}

/// What one read of the output pipe found.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pipe {
    Read,
    /// Open, with nothing to read yet.
    Waiting,
    Closed,
}

/// Passes on one bufferful of output, so the caller checks its stop between
/// reads however fast the command writes.
fn read(reader: &mut PipeReader, buffer: &mut [u8], output: &mut dyn FnMut(&[u8])) -> Pipe {
    match reader.read(buffer) {
        Ok(0) => Pipe::Closed,
        Ok(count) => {
            output(&buffer[..count]);
            Pipe::Read
        }
        Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
            Pipe::Waiting
        }
        Err(_) => Pipe::Closed,
    }
}

/// Passes on everything in the pipe, however the last read came out, once
/// the group is gone and so has written all it will; a process that left
/// the group may still hold the pipe open, so this stops at an empty pipe.
fn drain(reader: &mut PipeReader, buffer: &mut [u8], output: &mut dyn FnMut(&[u8])) {
    while read(reader, buffer, output) == Pipe::Read {}
}

/// Sends the interrupt Ctrl-C sends at a terminal to what the command
/// started, as `reach` says, and whether it could: processes that can't be
/// listed get only the kill, at once.
fn interrupt(reach: Reach, group: Pid) -> Result<bool, CommandError> {
    match reach {
        Reach::Group => signal(group, Signal::INT).map(|()| true),
        #[cfg(target_os = "linux")]
        Reach::Namespace => Ok(super::super::sandbox::members(group).is_ok_and(|members| {
            for member in members {
                // A member may have exited since it was listed.
                rustix::process::kill_process(member, Signal::INT).ok();
            }
            true
        })),
    }
}

/// Sends `signal` to every process left in `group`.
fn signal(group: Pid, signal: Signal) -> Result<(), CommandError> {
    match kill_process_group(group, signal) {
        // macOS answers EPERM for a group whose members are all zombies.
        Ok(()) | Err(Errno::SRCH | Errno::PERM) => Ok(()),
        Err(error) => Err(unconfirmed(&error.into())),
    }
}

fn exit(status: ExitStatus) -> Result<Exit, CommandError> {
    status
        .code()
        .map(Exit::Code)
        .or_else(|| status.signal().map(Exit::Signal))
        .ok_or_else(|| CommandError::Unconfirmed("the command reported no exit status".to_owned()))
}

fn unconfirmed(error: &io::Error) -> CommandError {
    CommandError::Unconfirmed(error.to_string())
}

#[cfg(test)]
mod tests;
