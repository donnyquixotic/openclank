//! One fair nonblocking loop retains all input progress and collects only validated stream frames.

use std::io::{self, Read as _};
use std::task::Poll;
use std::time::{Duration, Instant};

use oclank_core::record::ProcessIdentity;
use oclank_core::tools::Stop;

use super::capture::Streams;
use super::launch::Process;
use super::release::Unreaped;
use super::reports::{Event, Reports, Terminal};
use super::{Account, Failure, Released};
use crate::command::transport::decoder::{Decoded, Decoder};
use crate::command::transport::{Completion, Started};

enum Selected {
    Terminal(Terminal),
    Lost,
    Aborted,
}

/// Retains one supervisor and both screened collectors until its native exit is consumed.
pub(super) struct Pump<'a> {
    process: Process,
    decoder: Decoder,
    reports: Reports,
    streams: Streams<'a>,
    selected: Option<Selected>,
    pgid: Option<u32>,
    stopping: Option<Instant>,
    began: Instant,
    diagnostic: [u8; 8192],
    #[cfg(test)]
    bounded_no_exit: bool,
    #[cfg(test)]
    expected_point: Option<super::test_support::Point>,
}

impl<'a> Pump<'a> {
    /// Takes ownership before any report can be accepted or capture prepared.
    pub(super) fn new(process: Process, streams: Streams<'a>) -> Self {
        let reports = Reports::new(process.pid);
        Self {
            process,
            reports,
            streams,
            decoder: Decoder::default(),
            selected: None,
            pgid: None,
            stopping: None,
            began: Instant::now(),
            diagnostic: [0; 8192],
            #[cfg(test)]
            bounded_no_exit: false,
            #[cfg(test)]
            expected_point: None,
        }
    }

    /// Fairly advances input, cancellation, diagnostics and reports until release or failed reap.
    ///
    /// # Errors
    ///
    /// Returns caller abandonment after cleanup, or an unreaped failure without captures.
    pub(super) fn drive(
        mut self,
        stop: &Stop,
        mut started: impl FnMut(ProcessIdentity, Started) -> bool,
    ) -> Result<Released, Failure> {
        loop {
            self.observe_stop(stop);
            // A native terminal requires spec EOF, which a failed delivery cannot have supplied.
            if self.process.deliver().is_err() {
                self.lose();
            }
            if self.process.send_cancel().is_err() {
                self.process.close_control();
            }
            self.drain_diagnostics();
            self.read_report(&mut started);
            if let Some(selected) = self.selected.take() {
                #[cfg(test)]
                self.assert_point(&selected);
                match self.poll_release() {
                    Ok(Poll::Ready(())) => {
                        self.selected = Some(selected);
                        self.read_report(&mut started);
                        if self.decoder.partial() {
                            self.lose();
                        }
                        if let Some(selected) = self.selected.take() {
                            #[cfg(test)]
                            self.assert_point(&selected);
                            return self.finish(selected, stop);
                        }
                    }
                    Ok(Poll::Pending) => self.selected = Some(selected),
                    Err(Unreaped::Wait(kind)) => return Err(Failure::Wait(kind)),
                    Err(Unreaped::NoExitAfterKill) => return Err(Failure::NoExitAfterKill),
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Pins the terminal or lost-channel route before release observations are substituted.
    #[cfg(test)]
    pub(super) const fn expect_point(mut self, point: super::test_support::Point) -> Self {
        self.expected_point = Some(point);
        self
    }

    #[cfg(test)]
    fn assert_point(&self, selected: &Selected) {
        use super::test_support::Point;
        if let Some(expected) = self.expected_point {
            assert!(
                matches!(
                    (expected, selected),
                    (Point::Report, Selected::Terminal(Terminal::Report(_)))
                        | (
                            Point::LaunchError,
                            Selected::Terminal(Terminal::LaunchError(_))
                        )
                        | (Point::Lost, Selected::Lost)
                ),
                "native fixture reached a different release route"
            );
        }
    }

    /// Uses the release machine's fake unavailable observations after a real terminal or EOF.
    #[cfg(test)]
    pub(super) const fn with_bounded_no_exit(mut self) -> Self {
        self.bounded_no_exit = true;
        self
    }

    /// Samples the native child unless the dedicated bounded-no-exit fixture owns the seam.
    fn poll_release(&mut self) -> Result<Poll<()>, Unreaped> {
        #[cfg(test)]
        if self.bounded_no_exit {
            return self.process.owner.bounded_no_exit();
        }
        self.process.owner.poll(Instant::now())
    }

    fn observe_stop(&mut self, stop: &Stop) {
        if self.selected.is_some() {
            return;
        }
        let now = Instant::now();
        if stop.cancel().is_cancelled() {
            self.process.request_cancel();
            self.stopping.get_or_insert(now);
        } else if now >= stop.deadline() {
            self.stopping.get_or_insert_with(|| stop.deadline());
        }
        if self
            .stopping
            .is_some_and(|since| now.saturating_duration_since(since) >= Duration::from_secs(10))
        {
            self.lose();
        }
    }

    fn read_report(&mut self, started: &mut impl FnMut(ProcessIdentity, Started) -> bool) {
        let Some(file) = &mut self.process.reports else {
            return;
        };
        match self.decoder.poll(file) {
            Ok(Decoded::Pending) => {}
            Ok(Decoded::Eof) => {
                if !self.reports.terminal() {
                    self.lose();
                }
            }
            Err(_) => self.lose(),
            Ok(Decoded::Frame(frame)) => match self.reports.accept(frame) {
                Err(_) => self.lose(),
                Ok(Event::Identity) => {}
                Ok(Event::Started {
                    supervisor,
                    command,
                }) => {
                    if started(supervisor, command) {
                        self.pgid = Some(command.pgid);
                    } else {
                        self.selected = Some(Selected::Aborted);
                        self.process.abandon();
                        self.process.owner.terminal(Instant::now());
                    }
                }
                Ok(Event::Stdout(bytes)) => self.streams.stdout(&bytes),
                Ok(Event::Stderr(bytes)) => self.streams.stderr(&bytes),
                Ok(Event::Terminal(terminal)) => {
                    if !matches!(self.selected, Some(Selected::Aborted)) {
                        self.selected = Some(Selected::Terminal(terminal));
                    }
                    self.process.owner.terminal(Instant::now());
                }
            },
        }
    }

    fn lose(&mut self) {
        if !matches!(self.selected, Some(Selected::Aborted)) {
            self.selected = Some(Selected::Lost);
        }
        self.close();
    }

    fn close(&mut self) {
        self.process.close();
        self.process.owner.lost();
    }

    fn drain_diagnostics(&mut self) {
        let Some(file) = &mut self.process.diagnostics else {
            return;
        };
        match file.read(&mut self.diagnostic) {
            Ok(0) => self.process.diagnostics = None,
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => self.process.diagnostics = None,
        }
    }

    fn finish(self, selected: Selected, stop: &Stop) -> Result<Released, Failure> {
        let (account, failed) = match selected {
            Selected::Terminal(Terminal::Report(report)) => {
                let failed = [report.stdout.input_failed, report.stderr.input_failed];
                let Some(pgid) = self.pgid else {
                    return Err(Failure::StartedRejected);
                };
                (Account::Report { pgid, report }, failed)
            }
            Selected::Terminal(Terminal::LaunchError(error)) => {
                (Account::LaunchError(error), [false; 2])
            }
            Selected::Lost => {
                let completion = if stop.cancel().is_cancelled() {
                    Completion::Cancelled
                } else if Instant::now() >= stop.deadline() {
                    Completion::TimedOut
                } else {
                    Completion::Exited
                };
                (
                    Account::Lost {
                        pgid: self.pgid,
                        completion,
                    },
                    [true; 2],
                )
            }
            Selected::Aborted => return Err(Failure::StartedRejected),
        };
        let (stdout, stderr) = self.streams.finish(failed);
        Ok(Released {
            account,
            stdout,
            stderr,
            duration: self.began.elapsed(),
        })
    }
}
