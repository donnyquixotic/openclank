//! The runner on Windows: the launched program runs in a job of its own,
//! with its standard output and error on one pipe. A stop ends everything
//! in the job at once, since Windows has no interrupt to send first, reading
//! output throughout; whatever the program leaves running in its job when it
//! exits ends with it.

use std::io::{self, PipeReader, Read as _};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use openclank_core::record::Exit;
use openclank_core::tools::Stop;
use openclank_core::tools::command::CommandError;
use process_wrap::std::{ChildWrapper, CommandWrap, JobObject};

use super::super::environment::Environment;

/// How often a running command is checked for its stop and its exit.
const POLL: Duration = Duration::from_millis(10);

/// Put before every command, so PowerShell writes UTF-8, which the session
/// reads, instead of the console's code page; as Codex does.
const UTF8_OUTPUT: &str =
    "try { [Console]::OutputEncoding=[System.Text.Encoding]::UTF8 } catch {}\n";

/// How many bufferfuls of output may wait to be passed on; beyond them
/// the pipe fills, and a command that writes faster waits for it.
const QUEUED: usize = 4;

/// A command ready to start.
pub(in crate::command) struct Launch {
    pub(in crate::command) command: Command,
}

impl Launch {
    /// `command` run by the PowerShell at `shell` in `workspace` with
    /// `environment`, with [`powershell_arguments`].
    pub(in crate::command) fn plain(
        shell: &Path,
        command: &str,
        workspace: &Path,
        environment: &Environment,
    ) -> Self {
        let mut launched = Command::new(shell);
        launched
            .args(powershell_arguments(command))
            .current_dir(workspace)
            .env_clear()
            .envs(environment.variables());
        Self { command: launched }
    }
}

/// The arguments PowerShell runs `command` with: without your profile,
/// with the execution policy bypassed for that process only, so script
/// shims such as `npm`'s run, and writing UTF-8.
pub(in crate::command) fn powershell_arguments(command: &str) -> [String; 5] {
    [
        "-NoProfile".to_owned(),
        "-ExecutionPolicy".to_owned(),
        "Bypass".to_owned(),
        "-Command".to_owned(),
        format!("{UTF8_OUTPUT}{command}"),
    ]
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
    let (reader, writer) = io::pipe().map_err(CommandError::Start)?;
    // Started first, so no command runs without its output being read.
    let chunks = read(reader).map_err(CommandError::Start)?;
    let mut command = launch.command;
    command
        .stdin(Stdio::null())
        .stdout(writer.try_clone().map_err(CommandError::Start)?)
        .stderr(writer);
    let mut wrapped = CommandWrap::from(command);
    let spawned = wrapped.wrap(JobObject).spawn();
    // The builder holds the pipe's write ends until it is dropped, so only
    // the job's processes keep the pipe open afterwards.
    drop(wrapped);
    let mut child = spawned.map_err(CommandError::Start)?;
    let mut open = true;
    let mut exited = None;
    loop {
        if open {
            match chunks.recv_timeout(POLL) {
                Ok(chunk) => output(&chunk),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => open = false,
            }
        } else {
            thread::sleep(POLL);
        }
        if exited.is_none() {
            // The command itself, not the job: the job's own wait is for
            // every process in it.
            exited = child
                .inner_mut()
                .try_wait()
                .map_err(|error| unconfirmed(&error))?;
            // What the program left running in its job goes with it.
            if exited.is_some() {
                child.start_kill().map_err(|error| unconfirmed(&error))?;
            }
        }
        if let Err(stopped) = stop.check() {
            end(child.as_mut(), exited)?;
            while let Ok(chunk) = chunks.recv_timeout(POLL) {
                output(&chunk);
            }
            return Err(stopped.into());
        }
        if let (false, Some(status)) = (open, exited) {
            return exit(status);
        }
    }
}

/// Starts the thread that passes on what `reader` reads, one bufferful at
/// a time, until the pipe closes.
fn read(mut reader: PipeReader) -> io::Result<Receiver<Vec<u8>>> {
    let (chunks, received) = mpsc::sync_channel(QUEUED);
    thread::Builder::new()
        .name("command-output".to_owned())
        .spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            while let Ok(count @ 1..) = reader.read(&mut buffer) {
                if chunks.send(buffer[..count].to_vec()).is_err() {
                    break;
                }
            }
        })?;
    Ok(received)
}

/// Ends everything in `child`'s job and waits for the program itself,
/// unless it had `exited`.
fn end(child: &mut dyn ChildWrapper, exited: Option<ExitStatus>) -> Result<(), CommandError> {
    child.start_kill().map_err(|error| unconfirmed(&error))?;
    if exited.is_none() {
        while child
            .inner_mut()
            .try_wait()
            .map_err(|error| unconfirmed(&error))?
            .is_none()
        {
            thread::sleep(POLL);
        }
    }
    Ok(())
}

fn exit(status: ExitStatus) -> Result<Exit, CommandError> {
    status
        .code()
        .map(Exit::Code)
        .ok_or_else(|| CommandError::Unconfirmed("the command reported no exit status".to_owned()))
}

fn unconfirmed(error: &io::Error) -> CommandError {
    CommandError::Unconfirmed(error.to_string())
}

#[cfg(test)]
mod tests;
