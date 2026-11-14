//! One owner services bounded nonblocking I/O, stopping conditions, reaping and terminal reports.

use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use oclank_core::record::{Exit, Ownership};

use super::contain::{self, ContainmentError};
use super::entry;
use super::error::{Cause, Cleanup, Failure, Protocol, Stage};
use super::io::{Control, Reports, nonblocking};
use super::launch::{self, Launched};
use super::owner::Owner;
use crate::command::transport::{
    self, Completion, LaunchError, ReportFrame, RunReport, SandboxSpec, Started,
};

/// Runs one dedicated command until a terminal report or bounded failure cleanup.
///
/// # Errors
///
/// Returns a construction failure with no child spawned, or an execution failure whose
/// cleanup account distinguishes an empty tree from uncertain remaining ownership.
pub(super) fn run(spec: SandboxSpec<'static>, self_exe: &Path) -> Result<(), Failure> {
    Runner::new(spec, self_exe)?.execute(contain::contain_descendants)
}

impl Runner {
    fn new(spec: SandboxSpec<'static>, self_exe: &Path) -> Result<Self, Failure> {
        let mut input = Vec::new();
        transport::write_spec(&mut input, &spec).map_err(Cause::Transport)?;
        let timeout_ms = spec.timeout_ms;
        drop(spec);
        nonblocking(1).map_err(|error| Cause::io(Stage::Report, &error))?;
        nonblocking(3).map_err(|error| Cause::io(Stage::Control, &error))?;
        let mut reports = Reports::default();
        reports.push(&ReportFrame::Identity(entry::identity()?))?;
        reports.poll()?;
        if !reports.empty() {
            return Err(Cause::Io(Stage::Report, io::ErrorKind::WouldBlock).into());
        }
        let deadline = Instant::now()
            .checked_add(Duration::from_millis(timeout_ms))
            .ok_or(Cause::Timeout)?;
        let process = launch::spawn(self_exe, input)?;
        Ok(Self {
            owner: Owner::new(process),
            reports,
            control: Control::default(),
            deadline,
            phase: Phase::Launching,
            completion: Completion::Exited,
            drain_deadline: None,
            stderr_first: false,
        })
    }

    fn execute(
        &mut self,
        mut containment: impl FnMut() -> Result<(), ContainmentError>,
    ) -> Result<(), Failure> {
        match self.drive(&mut containment) {
            Ok(()) => Ok(()),
            Err(cause) => {
                let cleanup = self.owner.cleanup(&mut containment);
                if matches!(cause, Cause::Io(Stage::SpecDelivery, _))
                    && matches!(cleanup, Cleanup::Empty)
                {
                    match self.recover_launch_failure() {
                        Ok(true) => return Ok(()),
                        Ok(false) => {}
                        Err(cause) => return Err(Failure { cause, cleanup }),
                    }
                }
                Err(Failure { cause, cleanup })
            }
        }
    }
}

enum Phase {
    Launching,
    Running,
    LaunchFailed(LaunchError),
    Terminal,
}

/// Owns command lifecycle state through a terminal frame or bounded failure cleanup.
struct Runner {
    owner: Owner,
    reports: Reports,
    control: Control,
    deadline: Instant,
    phase: Phase,
    completion: Completion,
    drain_deadline: Option<Instant>,
    stderr_first: bool,
}

impl Runner {
    fn drive(
        &mut self,
        containment: &mut impl FnMut() -> Result<(), ContainmentError>,
    ) -> Result<(), Cause> {
        loop {
            self.check_drain_deadline()?;
            self.reports.poll()?;
            if matches!(self.phase, Phase::Terminal) && self.reports.empty() {
                return Ok(());
            }
            if self.control.poll()? {
                self.stop(Completion::Cancelled)?;
            }
            if self.owner.status().is_none() && Instant::now() >= self.deadline {
                self.stop(Completion::TimedOut)?;
            }
            self.owner.advance_stop(Instant::now())?;
            self.owner.process_mut().deliver()?;
            self.poll_launch()?;
            self.owner.poll_wait()?;
            self.check_drain_deadline()?;
            let contained = self.owner.contain(containment);
            if contained.is_some_and(|result| result.is_err()) {
                self.owner.process_mut().stdout.abandon();
                self.owner.process_mut().stderr.abandon();
            }
            if matches!(self.phase, Phase::Running) {
                self.poll_streams()?;
            }
            self.terminal(contained)?;
            if matches!(self.phase, Phase::Terminal) && self.reports.empty() {
                return Ok(());
            }
            self.pause();
        }
    }

    /// The first consumed exit fixes the final reporting window; progress never restarts it.
    fn check_drain_deadline(&mut self) -> Result<(), Cause> {
        if self.owner.status().is_some() && self.drain_deadline.is_none() {
            self.drain_deadline = Some(
                Instant::now()
                    .checked_add(Duration::from_secs(10))
                    .ok_or(Cause::Timeout)?,
            );
        }
        if self
            .drain_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(Cause::Io(Stage::Report, io::ErrorKind::TimedOut));
        }
        Ok(())
    }

    /// Retains priority while full so successive queue openings cannot favor the same stream.
    fn poll_streams(&mut self) -> Result<(), Cause> {
        if self.reports.full() {
            return Ok(());
        }
        let process = self.owner.process_mut();
        let (first, second) = if self.stderr_first {
            (&mut process.stderr, &mut process.stdout)
        } else {
            (&mut process.stdout, &mut process.stderr)
        };
        first.poll(&mut self.reports, self.stderr_first)?;
        second.poll(&mut self.reports, !self.stderr_first)?;
        self.stderr_first = !self.stderr_first;
        Ok(())
    }

    fn stop(&mut self, completion: Completion) -> Result<(), Cause> {
        // The target can execute before this loop observes the launch pipe closing.
        self.poll_launch()?;
        if self.owner.stop(Instant::now())? {
            self.completion = completion;
            if matches!(self.phase, Phase::Launching) {
                return Err(Cause::Protocol(Protocol::AbortedLaunch));
            }
        }
        Ok(())
    }

    fn recover_launch_failure(&mut self) -> Result<bool, Cause> {
        let error = match self.phase {
            Phase::LaunchFailed(error) => Some(error),
            Phase::Launching => {
                let mut failure = None;
                for _ in 0..2 {
                    match self.owner.process_mut().launch.poll()? {
                        Some(Launched::Failed(error)) => {
                            failure = Some(error);
                            break;
                        }
                        Some(Launched::Executed) => break,
                        None => {}
                    }
                }
                failure
            }
            Phase::Running | Phase::Terminal => None,
        };
        let Some(error) = error else {
            return Ok(false);
        };
        self.reports.push(&ReportFrame::LaunchError(error))?;
        self.reports.poll()?;
        if !self.reports.empty() {
            return Err(Cause::Io(Stage::Report, io::ErrorKind::WouldBlock));
        }
        self.phase = Phase::Terminal;
        Ok(true)
    }

    fn poll_launch(&mut self) -> Result<(), Cause> {
        if !matches!(self.phase, Phase::Launching) {
            return Ok(());
        }
        match self.owner.process_mut().launch.poll()? {
            None => {}
            Some(Launched::Executed) => {
                let pid = self.owner.process().child.id();
                self.reports
                    .push(&ReportFrame::Started(Started { pid, pgid: pid }))?;
                self.phase = Phase::Running;
            }
            Some(Launched::Failed(error)) => {
                self.phase = Phase::LaunchFailed(error);
            }
        }
        Ok(())
    }

    fn terminal(&mut self, contained: Option<Result<(), ContainmentError>>) -> Result<(), Cause> {
        let (Some(status), Some(containment)) = (self.owner.status(), contained) else {
            return Ok(());
        };
        match self.phase {
            Phase::Launching | Phase::Terminal => {}
            Phase::LaunchFailed(error) => {
                containment.map_err(|_| Cause::Protocol(Protocol::AbortedLaunch))?;
                self.reports.push(&ReportFrame::LaunchError(error))?;
                self.phase = Phase::Terminal;
            }
            Phase::Running => {
                let process = self.owner.process();
                if process.stdout.closed() && process.stderr.closed() {
                    let exit = status
                        .code()
                        .map(Exit::Code)
                        .or_else(|| status.signal().map(Exit::Signal))
                        .ok_or(Cause::Protocol(Protocol::Exit))?;
                    self.reports.push(&ReportFrame::Report(RunReport {
                        exit,
                        completion: self.completion,
                        ownership: if containment.is_ok() {
                            Ownership::Known
                        } else {
                            Ownership::Unknown
                        },
                        stdout: process.stdout.report,
                        stderr: process.stderr.report,
                    }))?;
                    self.phase = Phase::Terminal;
                }
            }
        }
        Ok(())
    }

    fn pause(&self) {
        let mut delay = Duration::from_millis(1);
        if self.owner.status().is_none() {
            let deadline = self.owner.deadline().unwrap_or(self.deadline);
            delay = delay.min(deadline.saturating_duration_since(Instant::now()));
        }
        std::thread::sleep(delay);
    }
}

#[cfg(test)]
mod tests;
