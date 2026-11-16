//! One fair nonblocking loop retains all input progress and passes on only validated stream frames.

use std::io::{self, Read as _};
use std::task::Poll;
use std::time::{Duration, Instant};

use oclank_core::tools::Stop;

use super::launch::Process;
use super::release::Unreaped;
use super::reports::{Event, Reports, Terminal};
use super::{Account, Failure};
use crate::command::transport::decoder::{Decoded, Decoder};

enum Selected {
    Terminal(Terminal),
    Lost,
}

/// Retains one supervisor until its native exit is consumed.
pub(super) struct Pump<'a> {
    process: Process,
    decoder: Decoder,
    reports: Reports,
    output: &'a mut dyn FnMut(&[u8]),
    selected: Option<Selected>,
    stopping: Option<Instant>,
    diagnostic: [u8; 8192],
}

impl<'a> Pump<'a> {
    /// Takes ownership before any report can be accepted.
    pub(super) fn new(process: Process, output: &'a mut dyn FnMut(&[u8])) -> Self {
        let reports = Reports::new(process.pid);
        Self {
            process,
            reports,
            output,
            decoder: Decoder::default(),
            selected: None,
            stopping: None,
            diagnostic: [0; 8192],
        }
    }

    /// Fairly advances input, cancellation, diagnostics and reports until release or failed reap.
    ///
    /// # Errors
    ///
    /// Returns an unreaped failure.
    pub(super) fn drive(mut self, stop: &Stop) -> Result<Account, Failure> {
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
            self.read_report();
            if let Some(selected) = self.selected.take() {
                match self.poll_release() {
                    Ok(Poll::Ready(())) => {
                        self.selected = Some(selected);
                        self.read_report();
                        if self.decoder.partial() {
                            self.lose();
                        }
                        if let Some(selected) = self.selected.take() {
                            return Ok(Self::finish(selected));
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

    fn poll_release(&mut self) -> Result<Poll<()>, Unreaped> {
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

    fn read_report(&mut self) {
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
                Ok(Event::Identity | Event::Started) => {}
                Ok(Event::Stdout(bytes) | Event::Stderr(bytes)) => (self.output)(&bytes),
                Ok(Event::Terminal(terminal)) => {
                    self.selected = Some(Selected::Terminal(terminal));
                    self.process.owner.terminal(Instant::now());
                }
            },
        }
    }

    fn lose(&mut self) {
        self.selected = Some(Selected::Lost);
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

    const fn finish(selected: Selected) -> Account {
        match selected {
            Selected::Terminal(Terminal::Report(report)) => Account::Report(report),
            Selected::Terminal(Terminal::LaunchError(error)) => Account::LaunchError(error),
            Selected::Lost => Account::Lost,
        }
    }
}
