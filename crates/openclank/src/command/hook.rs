//! Runs your hooks' commands in the shell commands use, as you and outside
//! the sandbox, with the environment commands get. The input goes on
//! standard input; standard output and error come back apart, each bounded.
//! Once the shell exits, or a stop or the hook's timeout comes, what it left
//! running in its group, or its job, ends as a command's does; what was read
//! of its output by [`LINGER`] after the shell exited is its answer.

use std::io::{self, ErrorKind, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use openclank_core::hooks::{HookError, HookExit, HookRunner};
use openclank_core::tools::{Stop, Stopped};

use super::environment::Environment;
use super::runner::Launch;
use crate::process::{self, Pipes, Process};

/// How often a running hook is checked for its end or a stop.
const POLL: Duration = Duration::from_millis(20);

/// The most of each stream kept; the rest is read and dropped, so the hook
/// isn't held writing it.
const CAPTURED: u64 = 1024 * 1024;

/// How long a hook's output is still read once its shell has exited: a
/// process it started outside its group, which ending the group misses, may
/// hold the output open long after.
const LINGER: Duration = Duration::from_millis(200);

/// The stream a piece of a hook's output came on.
#[derive(Clone, Copy)]
enum Stream {
    Output,
    Errors,
}

/// Runs your hooks.
pub(crate) struct Hooks {
    shell: PathBuf,
    environment: Environment,
}

impl Hooks {
    /// Runs hooks in the shell commands in `workspace` use, without the
    /// variables `excluded`.
    ///
    /// # Errors
    ///
    /// Returns why no shell was found.
    pub(crate) fn open(workspace: &Path, excluded: &[String]) -> io::Result<Self> {
        let (shell, _) = super::shell(std::env::var_os("PATH").as_deref(), workspace)?;
        Ok(Self {
            shell,
            environment: Environment::new(std::env::vars_os(), excluded).in_workspace(workspace),
        })
    }
}

impl HookRunner for Hooks {
    fn run(
        &self,
        command: &str,
        folder: &Path,
        input: &[u8],
        stop: &Stop,
    ) -> Result<HookExit, HookError> {
        // Stopped before its worker ran it, it doesn't start.
        stopped_already(stop)?;
        let mut launched = Launch::plain(&self.shell, command, folder, &self.environment).command;
        launched
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (mut child, pipes) = process::spawn(launched).map_err(HookError::Start)?;
        let Pipes {
            input: stdin,
            output,
            errors,
        } = pipes;
        // Each pipe on a thread of its own, so a hook that writes much before
        // reading its input can't hold the others.
        if let Some(mut stdin) = stdin {
            let input = input.to_vec();
            thread::spawn(move || stdin.write_all(&input).ok());
        }
        let (sent, pieces) = mpsc::channel();
        read(output, Stream::Output, sent.clone());
        read(errors, Stream::Errors, sent);
        let status = loop {
            if let Some(status) = process::exited(&mut child).map_err(HookError::Wait)? {
                break status;
            }
            stopped(&mut child, stop)?;
            thread::sleep(POLL);
        };
        // What it left running ends with it.
        process::end(&mut child);
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let lingering = Instant::now() + LINGER;
        while let Ok((stream, piece)) =
            pieces.recv_timeout(lingering.saturating_duration_since(Instant::now()))
        {
            match stream {
                Stream::Output => stdout.extend(piece),
                Stream::Errors => stderr.extend(piece),
            }
        }
        Ok(HookExit {
            code: status.code(),
            stdout,
            stderr,
        })
    }
}

/// Ends `child` and says why once `stop` fires.
fn stopped(child: &mut Process, stop: &Stop) -> Result<(), HookError> {
    stopped_already(stop).inspect_err(|_| process::end(child))
}

/// Why `stop` has fired, if it has.
fn stopped_already(stop: &Stop) -> Result<(), HookError> {
    stop.check().map_err(|stopped| match stopped {
        Stopped::Cancelled => HookError::Stopped,
        Stopped::TimedOut => HookError::TimedOut,
    })
}

/// Sends up to [`CAPTURED`] of `pipe` as it comes, and reads the rest to its
/// end, on a thread of its own.
fn read(pipe: Option<impl Read + Send + 'static>, stream: Stream, sent: Sender<(Stream, Vec<u8>)>) {
    let Some(mut pipe) = pipe else { return };
    thread::spawn(move || {
        let mut piece = [0; 8192];
        let mut kept = pipe.by_ref().take(CAPTURED);
        loop {
            match kept.read(&mut piece) {
                Ok(0) => break,
                Ok(length) => {
                    if sent.send((stream, piece[..length].to_vec())).is_err() {
                        return;
                    }
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
        io::copy(&mut pipe, &mut io::sink()).ok();
    });
}

#[cfg(test)]
mod tests;
