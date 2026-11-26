//! Runs your hooks' commands: by `sh -c` on Linux and macOS and PowerShell
//! on Windows, in the workspace, as you and outside the sandbox, with the
//! provider keys' variables left out, as commands have them. The input goes
//! on standard input; standard output and error come back apart. A stop or
//! the hook's timeout ends its group, or its job, as a stopped command's is.

use std::io::{Read, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use oclank_core::hooks::{HookExit, HookRunner};
use oclank_core::tools::Stop;

use crate::process::{self, Pipes};

/// How often a running hook is checked for its end or a stop.
const POLL: Duration = Duration::from_millis(20);

/// Runs hooks in one workspace.
pub(crate) struct Hooks {
    workspace: PathBuf,
    /// Left out of a hook's environment.
    excluded: Vec<String>,
}

impl Hooks {
    /// Runs hooks in `workspace` without the variables `excluded`.
    pub(crate) const fn new(workspace: PathBuf, excluded: Vec<String>) -> Self {
        Self {
            workspace,
            excluded,
        }
    }

    /// `command` as the shell commands use runs it.
    fn command(&self, command: &str) -> Command {
        let mut shell = if cfg!(windows) {
            let mut shell = Command::new("powershell.exe");
            shell.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            shell
        } else {
            let mut shell = Command::new("sh");
            shell.args(["-c", command]);
            shell
        };
        shell
            .current_dir(&self.workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for variable in &self.excluded {
            shell.env_remove(variable);
        }
        shell
    }
}

impl HookRunner for Hooks {
    fn run(&self, command: &str, input: &[u8], stop: &Stop) -> Result<HookExit, String> {
        let (
            mut child,
            Pipes {
                input: stdin,
                output,
                errors,
            },
        ) = process::spawn(self.command(command)).map_err(|error| error.to_string())?;
        // Each pipe on a thread of its own, so a hook that writes much before
        // reading its input can't hold the others.
        if let Some(mut stdin) = stdin {
            let input = input.to_vec();
            thread::spawn(move || stdin.write_all(&input).ok());
        }
        let (stdout, stderr) = (read(output), read(errors));
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(error) => return Err(error.to_string()),
            }
            if stop.check().is_err() {
                process::end(&mut child);
                return Err(if stop.cancel().is_cancelled() {
                    "was stopped".to_owned()
                } else {
                    "timed out".to_owned()
                });
            }
            thread::sleep(POLL);
        };
        Ok(HookExit {
            code: status.code(),
            stdout: stdout.join().unwrap_or_default(),
            stderr: stderr.join().unwrap_or_default(),
        })
    }
}

/// Reads `pipe` to its end on a thread of its own.
fn read(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            pipe.read_to_end(&mut bytes).ok();
        }
        bytes
    })
}

#[cfg(test)]
mod tests;
