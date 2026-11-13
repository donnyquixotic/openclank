//! Nonblocking pipe state retains partial frames and bounds queued output without blocking control.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd as _;

use nix::fcntl::{FcntlArg, OFlag, fcntl};

use super::error::{Cause, Protocol, Stage};
use crate::command::transport::{self, MAX_PAYLOAD_BYTES, ReportFrame, StreamReport};

pub(super) fn nonblocking(fd: i32) -> io::Result<()> {
    let flags = OFlag::from_bits_retain(fcntl(fd, FcntlArg::F_GETFL)?);
    fcntl(fd, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
    Ok(())
}

/// Retains the unwritten suffix of one wire message.
pub(super) struct Pending {
    bytes: Vec<u8>,
    offset: usize,
}

impl Pending {
    pub(super) const fn new(bytes: Vec<u8>) -> Self {
        Self { bytes, offset: 0 }
    }

    pub(super) fn write(&mut self, fd: &impl std::os::fd::AsFd) -> io::Result<bool> {
        match nix::unistd::write(fd, &self.bytes[self.offset..]) {
            Ok(0) => Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => {
                self.offset += count;
                Ok(self.offset == self.bytes.len())
            }
            Err(nix::errno::Errno::EAGAIN | nix::errno::Errno::EINTR) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
}

#[derive(Default)]
/// Queues frames; stream producers observe `full` before adding another bounded chunk.
pub(super) struct Reports {
    frames: VecDeque<Pending>,
    bytes: usize,
}

impl Reports {
    pub(super) fn push(&mut self, frame: &ReportFrame<'_>) -> Result<(), Cause> {
        let mut bytes = Vec::new();
        transport::write_report(&mut bytes, frame).map_err(Cause::Transport)?;
        self.bytes += bytes.len();
        self.frames.push_back(Pending::new(bytes));
        Ok(())
    }

    pub(super) fn poll(&mut self) -> Result<(), Cause> {
        if let Some(pending) = self.frames.front_mut() {
            let before = pending.offset;
            let done = pending
                .write(&io::stdout())
                .map_err(|error| Cause::io(Stage::Report, &error))?;
            self.bytes -= pending.offset - before;
            if done {
                self.frames.pop_front();
            }
        }
        Ok(())
    }

    pub(super) fn empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub(super) const fn full(&self) -> bool {
        self.bytes >= 2 * (MAX_PAYLOAD_BYTES + 5)
    }
}

/// Owns one command pipe and its raw byte account.
pub(super) struct Stream {
    input: Option<File>,
    buffer: Vec<u8>,
    pub(super) report: StreamReport,
}

impl Stream {
    pub(super) fn new(input: File) -> Self {
        Self {
            input: Some(input),
            buffer: vec![0; MAX_PAYLOAD_BYTES],
            report: StreamReport {
                bytes: 0,
                input_failed: false,
            },
        }
    }

    pub(super) fn poll(&mut self, reports: &mut Reports, stderr: bool) -> Result<(), Cause> {
        if reports.full() {
            return Ok(());
        }
        let Some(input) = &mut self.input else {
            return Ok(());
        };
        match input.read(&mut self.buffer) {
            Ok(0) => {
                self.input = None;
            }
            Ok(count) => {
                self.report.bytes +=
                    u64::try_from(count).map_err(|_| Cause::Protocol(Protocol::Mapping))?;
                let bytes = (&self.buffer[..count]).into();
                reports.push(&if stderr {
                    ReportFrame::Stderr(bytes)
                } else {
                    ReportFrame::Stdout(bytes)
                })?;
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => self.abandon(),
        }
        Ok(())
    }

    pub(super) const fn closed(&self) -> bool {
        self.input.is_none()
    }

    pub(super) fn abandon(&mut self) {
        if self.input.take().is_some() {
            self.report.input_failed = true;
        }
    }
}

#[derive(Default)]
/// Retains one fragmented cancel frame independently of EOF.
pub(super) struct Control {
    bytes: [u8; 5],
    used: usize,
    closed: bool,
}

impl Control {
    pub(super) fn poll(&mut self) -> Result<bool, Cause> {
        if self.closed {
            return Ok(false);
        }
        match nix::unistd::read(3, &mut self.bytes[self.used..]) {
            Ok(0) if self.used == 0 => {
                self.closed = true;
                Ok(true)
            }
            Ok(0) => Err(Cause::Protocol(Protocol::Control)),
            Ok(count) => {
                self.used += count;
                if self.used == 5 {
                    if self.bytes != [1, 0, 0, 0, 1] {
                        return Err(Cause::Protocol(Protocol::Control));
                    }
                    self.used = 0;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            Err(nix::errno::Errno::EAGAIN | nix::errno::Errno::EINTR) => Ok(false),
            Err(error) => Err(Cause::io(Stage::Control, &error.into())),
        }
    }
}

pub(super) fn prepare(input: &File) -> Result<(), Cause> {
    nonblocking(input.as_raw_fd()).map_err(|error| Cause::io(Stage::Pipes, &error))
}

#[cfg(test)]
mod tests;
