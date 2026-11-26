//! Runs your hooks' commands in the shell commands use, as you and outside
//! the sandbox, with the environment commands get. The input goes on
//! standard input; standard output and error come back apart, each bounded.
//! Once the shell exits, or a stop or the hook's timeout comes, what it left
//! running in its group, or its job, ends as a command's does.

use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread::{self, JoinHandle};
use std::time::Duration;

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
            environment: Environment::new(std::env::vars_os(), excluded),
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
        let (stdout, stderr) = (read(output), read(errors));
        let status = loop {
            if let Some(status) = child.try_wait().map_err(HookError::Wait)? {
                break status;
            }
            stopped(&mut child, stop)?;
            thread::sleep(POLL);
        };
        // What it left running ends with it.
        process::end(&mut child);
        while !(stdout.is_finished() && stderr.is_finished()) {
            stopped(&mut child, stop)?;
            thread::sleep(POLL);
        }
        Ok(HookExit {
            code: status.code(),
            stdout: stdout.join().unwrap_or_default(),
            stderr: stderr.join().unwrap_or_default(),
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

/// Reads up to [`CAPTURED`] of `pipe`, and the rest to its end, on a thread
/// of its own.
fn read(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            pipe.by_ref().take(CAPTURED).read_to_end(&mut bytes).ok();
            io::copy(&mut pipe, &mut io::sink()).ok();
        }
        bytes
    })
}

#[cfg(test)]
mod tests;
