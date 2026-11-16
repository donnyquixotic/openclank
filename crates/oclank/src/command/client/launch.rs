//! Pipe preparation is complete before the client takes ownership of a newly spawned supervisor.

use std::fs::File;
use std::io;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use command_fds::{CommandFdExt as _, FdMapping};
use nix::fcntl::OFlag;
use oclank_core::tools::Stop;

use super::Failure;
use super::io::{Pending, nonblocking};
use super::release::Owner;
use crate::command::transport::{self, SandboxSpec};

enum Cancel {
    Idle,
    Writing(Pending),
    Sent,
}

/// Owns one waitable supervisor and its nonblocking parent endpoints.
pub(super) struct Process {
    pub(super) owner: Owner<Child>,
    pub(super) pid: u32,
    input: Option<(File, Pending)>,
    pub(super) reports: Option<File>,
    pub(super) diagnostics: Option<File>,
    control: Option<File>,
    cancel: Cancel,
}

/// Prepares every parent pipe before creating the waitable private supervisor.
///
/// # Errors
///
/// Returns a startup failure without transferring a child to the caller.
pub(super) fn spawn(
    self_exe: &Path,
    spec: &SandboxSpec<'_>,
    stop: &Stop,
) -> Result<Process, Failure> {
    waitable()?;
    let mut bytes = Vec::new();
    transport::write_spec(&mut bytes, spec).map_err(Failure::Spec)?;
    let (spec_read, spec_write) = pipe()?;
    let (report_read, report_write) = pipe()?;
    let (diagnostic_read, diagnostic_write) = pipe()?;
    let (control_read, control_write) = pipe()?;
    for file in [&spec_write, &report_read, &diagnostic_read, &control_write] {
        nonblocking(file).map_err(|error| Failure::Spawn(error.kind()))?;
    }
    let mut command = Command::new(self_exe);
    command
        .arg("sandbox-exec")
        .env_clear()
        .stdin(Stdio::from(spec_read))
        .stdout(Stdio::from(report_write))
        .stderr(Stdio::from(diagnostic_write))
        .fd_mappings(vec![FdMapping {
            parent_fd: control_read.into(),
            child_fd: 3,
        }])
        .map_err(|_| Failure::Mapping)?;
    // The detached supervisor must not become a group leader before setsid.
    if spec.terminal == transport::Terminal::Inherited {
        command.process_group(0);
    }
    stop.check().map_err(Failure::Stopped)?;
    let child = command
        .spawn()
        .map_err(|error| Failure::Spawn(error.kind()))?;
    drop(command);
    let pid = child.id();
    Ok(Process {
        owner: Owner::new(child),
        pid,
        input: Some((spec_write, Pending::new(bytes))),
        reports: Some(report_read),
        diagnostics: Some(diagnostic_read),
        control: Some(control_write),
        cancel: Cancel::Idle,
    })
}

fn waitable() -> Result<(), Failure> {
    static WAITABLE: OnceLock<Result<(), io::ErrorKind>> = OnceLock::new();
    // Retaining one caught action prevents inherited automatic reaping from releasing child PIDs.
    (*WAITABLE.get_or_init(|| {
        signal_hook::flag::register(
            signal_hook::consts::SIGCHLD,
            Arc::new(AtomicBool::new(false)),
        )
        .map(|_| ())
        .map_err(|error| error.kind())
    }))
    .map_err(Failure::Spawn)
}

fn pipe() -> Result<(File, File), Failure> {
    nix::unistd::pipe2(OFlag::O_CLOEXEC)
        .map(|(read, write)| (File::from(read), File::from(write)))
        .map_err(|error| Failure::Spawn(io::Error::from(error).kind()))
}

#[cfg(test)]
pub(super) fn synthetic(root: &Path, mode: &str, spec: &SandboxSpec<'_>) -> Process {
    let mut bytes = Vec::new();
    transport::write_spec(&mut bytes, spec).unwrap();
    let (spec_read, spec_write) = pipe().unwrap();
    let (report_read, report_write) = pipe().unwrap();
    let (diagnostic_read, diagnostic_write) = pipe().unwrap();
    let (control_read, control_write) = pipe().unwrap();
    for file in [&spec_write, &report_read, &diagnostic_read, &control_write] {
        nonblocking(file).unwrap();
    }
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "command::client::tests::synthetic::supervisor_fixture",
            "--nocapture",
        ])
        .env_clear()
        .env("HOME", root)
        .env("OCLANK_SYNTHETIC_ROOT", root)
        .env("OCLANK_SYNTHETIC_MODE", mode)
        .process_group(0)
        .stdin(Stdio::from(spec_read))
        .stdout(Stdio::null())
        .stderr(Stdio::from(diagnostic_write))
        .fd_mappings(vec![
            FdMapping {
                parent_fd: control_read.into(),
                child_fd: 3,
            },
            FdMapping {
                parent_fd: report_write.into(),
                child_fd: 4,
            },
        ])
        .unwrap();
    let child = command.spawn().unwrap();
    drop(command);
    let pid = child.id();
    Process {
        owner: Owner::new(child),
        pid,
        input: Some((spec_write, Pending::new(bytes))),
        reports: Some(report_read),
        diagnostics: Some(diagnostic_read),
        control: Some(control_write),
        cancel: Cancel::Idle,
    }
}

impl Process {
    /// Attempts one nonblocking spec write, closing the pipe after complete delivery.
    ///
    /// # Errors
    ///
    /// Returns a zero-length write or permanent pipe failure, retaining the pending input.
    pub(super) fn deliver(&mut self) -> io::Result<()> {
        if let Some((file, pending)) = &mut self.input
            && pending.poll(file)?
        {
            self.input = None;
        }
        Ok(())
    }

    /// Retains the first cancel request without duplicating or restarting its bytes.
    pub(super) fn request_cancel(&mut self) {
        if matches!(self.cancel, Cancel::Idle) {
            self.cancel = Cancel::Writing(Pending::new(vec![1, 0, 0, 0, 1]));
        }
    }

    /// Advances the retained cancel frame through short writes and backpressure.
    ///
    /// # Errors
    ///
    /// Returns a zero-length write or permanent control-pipe failure.
    pub(super) fn send_cancel(&mut self) -> io::Result<()> {
        if let (Cancel::Writing(pending), Some(file)) = (&mut self.cancel, &mut self.control)
            && pending.poll(file)?
        {
            self.cancel = Cancel::Sent;
        }
        Ok(())
    }

    /// Closes every remaining parent endpoint for lost-channel cleanup or after release.
    pub(super) fn close(&mut self) {
        self.input = None;
        self.reports = None;
        self.diagnostics = None;
        self.control = None;
    }

    /// Retires cancellation delivery after its control pipe fails.
    pub(super) fn close_control(&mut self) {
        self.control = None;
        self.cancel = Cancel::Sent;
    }

    /// Ends input delivery while retaining report and diagnostic pipes for cleanup.
    pub(super) fn abandon(&mut self) {
        self.input = None;
        self.close_control();
    }
}

#[cfg(test)]
mod tests;
