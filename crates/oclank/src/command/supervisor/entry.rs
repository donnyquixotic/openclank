//! Native initialization establishes waitable child ownership and reads the supervisor identity.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Write as _};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use nix::sys::prctl::{set_child_subreaper, set_pdeathsig};
use nix::sys::signal::Signal;
use nix::unistd::{close, getppid, setsid};
use oclank_core::record::ProcessIdentity;

use super::error::{Cause, Failure, Protocol, Stage};
use crate::command::{helper, transport};

/// Routes the private supervisor before application startup.
pub(super) fn dispatch() -> Option<ExitCode> {
    if std::env::args_os().nth(1).as_deref() != Some(OsStr::new("sandbox-exec")) {
        return None;
    }
    Some(match execute() {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            let _ = writeln!(io::stderr().lock(), "{failure}");
            ExitCode::FAILURE
        }
    })
}

fn execute() -> Result<(), Failure> {
    helper::close_inherited().map_err(|error| Cause::io(Stage::Descriptors, &error))?;
    let spec = transport::read_spec(SpecInput);
    close(0).map_err(|error| Cause::io(Stage::Spec, &error.into()))?;
    let spec = spec.map_err(Cause::Transport)?;
    initialize(spec.engine_pid)?;
    if spec.terminal == transport::Terminal::Detached {
        setsid().map_err(|error| Cause::io(Stage::Terminal, &error.into()))?;
    }
    super::runner::run(spec, Path::new("/proc/self/exe"))
}

/// Initializes a childless supervisor and verifies its kernel parent.
///
/// # Errors
///
/// Returns a setup or parent mismatch; the dedicated caller must exit on failure.
pub(super) fn initialize(engine_pid: u32) -> Result<(), Cause> {
    set_child_subreaper(true).map_err(|error| Cause::io(Stage::Signals, &error.into()))?;
    set_pdeathsig(Signal::SIGKILL).map_err(|error| Cause::io(Stage::Signals, &error.into()))?;
    if u32::try_from(getppid().as_raw()).ok() != Some(engine_pid) {
        return Err(Cause::Parent);
    }
    // A caught handler clears inherited automatic reaping; the registry retains it until exit.
    signal_hook::flag::register(
        signal_hook::consts::SIGCHLD,
        Arc::new(AtomicBool::new(false)),
    )
    .map_err(|error| Cause::io(Stage::Signals, &error))?;
    Ok(())
}

/// Reads the current process's kernel start ticks and boot identity.
///
/// # Errors
///
/// Returns a failed or malformed proc observation.
pub(super) fn identity() -> Result<ProcessIdentity, Cause> {
    let stat = fs::read("/proc/self/stat").map_err(|error| Cause::io(Stage::Identity, &error))?;
    let delimiter = stat
        .windows(2)
        .rposition(|bytes| bytes == b") ")
        .ok_or(Cause::Protocol(Protocol::Identity))?;
    let ticks = stat[delimiter + 2..]
        .split(u8::is_ascii_whitespace)
        .filter(|word| !word.is_empty())
        .nth(19)
        .and_then(|word| std::str::from_utf8(word).ok())
        .and_then(|word| word.parse().ok())
        .ok_or(Cause::Protocol(Protocol::Identity))?;
    let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map_err(|error| Cause::io(Stage::Identity, &error))?;
    Ok(ProcessIdentity {
        pid: std::process::id(),
        start_time: ticks,
        boot_id: boot_id.trim().to_owned(),
    })
}

struct SpecInput;

impl Read for SpecInput {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        nix::unistd::read(0, bytes).map_err(io::Error::from)
    }
}

#[cfg(test)]
pub(super) mod tests;
