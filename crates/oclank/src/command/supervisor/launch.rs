//! All pipe preparation precedes spawn; the returned process owns every post-spawn resource.

use std::fs::File;
use std::io::{self, Read};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use command_fds::{CommandFdExt as _, FdMapping};
use nix::fcntl::OFlag;

use super::error::{Cause, Protocol, Stage};
use super::io::{Pending, Stream, prepare};
use crate::command::transport::LaunchError;

/// Owns the child and every parent-side pipe immediately after spawn.
pub(super) struct Process {
    pub(super) child: Child,
    pub(super) input: Option<(File, Pending)>,
    pub(super) launch: Launch,
    pub(super) stdout: Stream,
    pub(super) stderr: Stream,
    pub(super) group: rustix::process::Pid,
}

/// Starts the private helper in its own group after preparing every nonblocking parent pipe.
///
/// On success the caller owns child reaping and cleanup of its descendants.
///
/// # Errors
///
/// Returns pipe, mapping or spawn failure before a child owner is returned.
pub(super) fn spawn(self_exe: &Path, spec: Vec<u8>) -> Result<Process, Cause> {
    let (spec_read, spec_write) = pipe()?;
    let (stdout_read, stdout_write) = pipe()?;
    let (stderr_read, stderr_write) = pipe()?;
    let (launch_read, launch_write) = pipe()?;
    for input in [&spec_write, &stdout_read, &stderr_read, &launch_read] {
        prepare(input)?;
    }
    let mut command = Command::new(self_exe);
    command
        .arg("command-exec")
        .env_clear()
        .process_group(0)
        .stdin(Stdio::from(spec_read))
        .stdout(Stdio::from(stdout_write))
        .stderr(Stdio::from(launch_write))
        .fd_mappings(vec![FdMapping {
            parent_fd: stderr_write.into(),
            child_fd: 3,
        }])
        .map_err(|_| Cause::Protocol(Protocol::Mapping))?;
    let stdout = Stream::new(stdout_read);
    let stderr = Stream::new(stderr_read);
    let child = command
        .spawn()
        .map_err(|error| Cause::io(Stage::Spawn, &error))?;
    drop(command);
    let group = rustix::process::Pid::from_child(&child);
    Ok(Process {
        child,
        input: Some((spec_write, Pending::new(spec))),
        launch: Launch::new(launch_read),
        stdout,
        stderr,
        group,
    })
}

fn pipe() -> Result<(File, File), Cause> {
    nix::unistd::pipe2(OFlag::O_CLOEXEC)
        .map(|(reader, writer)| (File::from(reader), File::from(writer)))
        .map_err(|error| Cause::io(Stage::Pipes, &error.into()))
}

impl Process {
    /// Attempts one nonblocking spec write, closing its pipe when all bytes were sent.
    ///
    /// Partial writes, interruptions and backpressure retain the pending suffix.
    ///
    /// # Errors
    ///
    /// Returns a zero-length write or nonretryable spec-delivery failure.
    pub(super) fn deliver(&mut self) -> Result<(), Cause> {
        if let Some((writer, pending)) = &mut self.input
            && pending
                .write(writer)
                .map_err(|error| Cause::io(Stage::SpecDelivery, &error))?
        {
            self.input = None;
        }
        Ok(())
    }
}

/// Distinguishes target execution from a reported helper setup failure.
pub(super) enum Launched {
    Executed,
    Failed(LaunchError),
}

/// Accumulates the fixed-size helper response through EOF.
pub(super) struct Launch {
    input: Option<File>,
    bytes: [u8; 6],
    used: usize,
}

impl Launch {
    /// Takes the helper response pipe, which must already be nonblocking.
    pub(super) const fn new(input: File) -> Self {
        Self {
            input: Some(input),
            bytes: [0; 6],
            used: 0,
        }
    }

    /// Retains partial responses and reports launch success or failure only after EOF.
    ///
    /// Partial reads, interruptions, backpressure and calls after EOF return no new event.
    ///
    /// # Errors
    ///
    /// Returns malformed launch bytes or a nonretryable read failure.
    pub(super) fn poll(&mut self) -> Result<Option<Launched>, Cause> {
        let Some(input) = &mut self.input else {
            return Ok(None);
        };
        match input.read(&mut self.bytes[self.used..]) {
            Ok(0) => {
                self.input = None;
                match self.used {
                    0 => Ok(Some(Launched::Executed)),
                    5 if (1..=10).contains(&self.bytes[0]) => {
                        let errno = i32::from_le_bytes(
                            self.bytes[1..5]
                                .try_into()
                                .map_err(|_| Cause::Protocol(Protocol::Launch))?,
                        );
                        if errno <= 0 {
                            return Err(Cause::Protocol(Protocol::Launch));
                        }
                        Ok(Some(Launched::Failed(LaunchError {
                            step: self.bytes[0],
                            errno,
                        })))
                    }
                    _ => Err(Cause::Protocol(Protocol::Launch)),
                }
            }
            Ok(count) => {
                self.used += count;
                if self.used == 6 {
                    return Err(Cause::Protocol(Protocol::Launch));
                }
                Ok(None)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(Cause::io(Stage::Launch, &error)),
        }
    }
}

#[cfg(test)]
mod tests;
