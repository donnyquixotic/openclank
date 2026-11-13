//! Report ordering binds one actual supervisor identity to one command and its raw stream counts.

use std::borrow::Cow;

use oclank_core::record::ProcessIdentity;

use crate::command::transport::{LaunchError, ReportFrame, RunReport, Started};

/// A protocol refusal carries no untrusted metadata or stream bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum Protocol {
    #[error("supervisor reports are out of order")]
    Sequence,
    #[error("supervisor identity differs from the spawned child")]
    Identity,
    #[error("command process identity is invalid")]
    Started,
    #[error("supervisor stream counts differ from received bytes")]
    Counts,
    #[error("supervisor launch failure is invalid")]
    Launch,
}

/// Terminal accounts remain unreleased until the engine consumes its supervisor's exit.
pub(super) enum Terminal {
    Report(RunReport),
    LaunchError(LaunchError),
}

/// Validated events contain only data permitted at their position in the protocol.
pub(super) enum Event<'a> {
    Identity,
    Started {
        supervisor: ProcessIdentity,
        command: Started,
    },
    Stdout(Cow<'a, [u8]>),
    Stderr(Cow<'a, [u8]>),
    Terminal(Terminal),
}

enum Phase {
    Identity,
    Launch(ProcessIdentity),
    Running,
    Terminal,
    Failed,
}

/// Validates one supervisor's ordered stream without retaining raw output.
pub(super) struct Reports {
    supervisor: u32,
    phase: Phase,
    counts: [u64; 2],
}

impl Reports {
    pub(super) const fn new(supervisor: u32) -> Self {
        Self {
            supervisor,
            phase: Phase::Identity,
            counts: [0; 2],
        }
    }

    /// Accepts exactly one identity, then either launch failure or started/streams/report.
    ///
    /// # Errors
    ///
    /// Refuses foreign identity, invalid command identity, ordering, counts or launch metadata.
    /// A refusal permanently prevents this validator accepting further frames.
    pub(super) fn accept<'a>(&mut self, frame: ReportFrame<'a>) -> Result<Event<'a>, Protocol> {
        let result = self.validate(frame);
        if result.is_err() {
            self.phase = Phase::Failed;
        }
        result
    }

    pub(super) const fn terminal(&self) -> bool {
        matches!(self.phase, Phase::Terminal)
    }

    fn validate<'a>(&mut self, frame: ReportFrame<'a>) -> Result<Event<'a>, Protocol> {
        match frame {
            ReportFrame::Identity(identity) => {
                if !matches!(self.phase, Phase::Identity) {
                    return Err(Protocol::Sequence);
                }
                if identity.pid == 0 || identity.pid != self.supervisor {
                    return Err(Protocol::Identity);
                }
                self.phase = Phase::Launch(identity);
                Ok(Event::Identity)
            }
            ReportFrame::Started(command) => {
                let Phase::Launch(supervisor) = std::mem::replace(&mut self.phase, Phase::Failed)
                else {
                    return Err(Protocol::Sequence);
                };
                if command.pid == 0 || command.pid == self.supervisor || command.pgid != command.pid
                {
                    return Err(Protocol::Started);
                }
                self.phase = Phase::Running;
                Ok(Event::Started {
                    supervisor,
                    command,
                })
            }
            ReportFrame::Stdout(bytes) => {
                self.count(0, bytes.len())?;
                Ok(Event::Stdout(bytes))
            }
            ReportFrame::Stderr(bytes) => {
                self.count(1, bytes.len())?;
                Ok(Event::Stderr(bytes))
            }
            ReportFrame::LaunchError(error) => {
                if !matches!(self.phase, Phase::Launch(_)) {
                    return Err(Protocol::Sequence);
                }
                if !(1..=10).contains(&error.step) || error.errno <= 0 {
                    return Err(Protocol::Launch);
                }
                self.phase = Phase::Terminal;
                Ok(Event::Terminal(Terminal::LaunchError(error)))
            }
            ReportFrame::Report(report) => {
                if !matches!(self.phase, Phase::Running) {
                    return Err(Protocol::Sequence);
                }
                if [report.stdout.bytes, report.stderr.bytes] != self.counts {
                    return Err(Protocol::Counts);
                }
                self.phase = Phase::Terminal;
                Ok(Event::Terminal(Terminal::Report(report)))
            }
        }
    }

    fn count(&mut self, stream: usize, bytes: usize) -> Result<(), Protocol> {
        if !matches!(self.phase, Phase::Running) {
            return Err(Protocol::Sequence);
        }
        self.counts[stream] = u64::try_from(bytes)
            .ok()
            .and_then(|bytes| self.counts[stream].checked_add(bytes))
            .ok_or(Protocol::Counts)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
