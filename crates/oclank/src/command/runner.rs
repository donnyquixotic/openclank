//! The portable command runner: the shell runs in its own process group with
//! its standard output and error on one pipe, and the whole group is killed
//! when the command is stopped or once the shell exits.

use std::io::{self, ErrorKind, PipeReader, Read as _};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::Duration;

use oclank_core::record::Exit;
use oclank_core::tools::Stop;
use oclank_core::tools::command::CommandError;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};

use super::environment::Environment;

/// How often a running command is checked for its stop and its exit.
const POLL: Duration = Duration::from_millis(10);

/// Runs `shell -c command` in `workspace` with `environment` until it exits
/// and its output closes, or `stop` fires.
///
/// # Errors
///
/// Returns [`CommandError::Stopped`] once the group was killed on a stop,
/// [`CommandError::Start`] when nothing could start, and
/// [`CommandError::Unconfirmed`] when the shell could not be waited for.
pub(super) fn run(
    shell: &Path,
    command: &str,
    workspace: &Path,
    environment: &Environment,
    stop: &Stop,
    output: &mut dyn FnMut(&[u8]),
) -> Result<Exit, CommandError> {
    stop.check()?;
    let (mut reader, writer) = io::pipe().map_err(CommandError::Start)?;
    rustix::io::ioctl_fionbio(&reader, true).map_err(|error| CommandError::Start(error.into()))?;
    // The builder holds the pipe's write ends until this statement ends, so
    // only the command's group keeps the pipe open afterwards.
    let mut child = Command::new(shell)
        .arg("-c")
        .arg(command)
        .current_dir(workspace)
        .env_clear()
        .envs(environment.variables())
        .stdin(Stdio::null())
        .stdout(writer.try_clone().map_err(CommandError::Start)?)
        .stderr(writer)
        .process_group(0)
        .spawn()
        .map_err(CommandError::Start)?;
    let group = Pid::from_child(&child);
    let mut open = true;
    let mut exited = None;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        open = open && drain(&mut reader, &mut buffer, output);
        if exited.is_none() {
            exited = child.try_wait().map_err(|error| unconfirmed(&error))?;
            // What the shell left running in its group goes with it.
            if exited.is_some() {
                kill(group)?;
            }
        }
        if let (false, Some(status)) = (open, exited) {
            return exit(status);
        }
        if let Err(stopped) = stop.check() {
            kill(group)?;
            if exited.is_none() {
                child.wait().map_err(|error| unconfirmed(&error))?;
            }
            return Err(stopped.into());
        }
        thread::sleep(POLL);
    }
}

/// Passes on what the pipe holds now, and says whether it is still open.
fn drain(reader: &mut PipeReader, buffer: &mut [u8], output: &mut dyn FnMut(&[u8])) -> bool {
    loop {
        match reader.read(buffer) {
            Ok(0) => return false,
            Ok(count) => output(&buffer[..count]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return error.kind() == ErrorKind::WouldBlock,
        }
    }
}

/// Kills every process left in `group`.
fn kill(group: Pid) -> Result<(), CommandError> {
    match kill_process_group(group, Signal::KILL) {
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
        .ok_or_else(|| CommandError::Unconfirmed("the shell reported no exit status".to_owned()))
}

fn unconfirmed(error: &io::Error) -> CommandError {
    CommandError::Unconfirmed(error.to_string())
}

#[cfg(test)]
mod tests;
