//! Nonblocking pipe state retains partial frames and bounds queued output without blocking control.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd as _;

use nix::fcntl::{FcntlArg, OFlag, fcntl};

use super::error::{Cause, Protocol, Stage};
use crate::command::transport::{self, MAX_PAYLOAD_BYTES, ReportFrame, StreamReport};

/// Enables nonblocking I/O while preserving the descriptor’s other status flags.
///
/// # Errors
///
/// Returns a failed descriptor query or status update.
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
    /// Starts one nonempty serialized message.
    pub(super) const fn new(bytes: Vec<u8>) -> Self {
        Self { bytes, offset: 0 }
    }

    /// Attempts one write to a nonblocking descriptor while this message is incomplete.
    ///
    /// Returns true when complete, or false after a partial write, interruption or backpressure.
    ///
    /// # Errors
    ///
    /// Returns a zero-length write or a nonretryable I/O failure.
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

/// Queues frames; stream producers observe `full` before adding another bounded chunk.
#[derive(Default)]
pub(super) struct Reports {
    frames: VecDeque<Pending>,
    bytes: usize,
}

impl Reports {
    /// Serializes a frame before queueing it; stream callers must first observe `full`.
    ///
    /// # Errors
    ///
    /// Returns a frame encoding failure without changing the queue.
    pub(super) fn push(&mut self, frame: &ReportFrame<'_>) -> Result<(), Cause> {
        let mut bytes = Vec::new();
        transport::write_report(&mut bytes, frame).map_err(Cause::Transport)?;
        self.bytes += bytes.len();
        self.frames.push_back(Pending::new(bytes));
        Ok(())
    }

    /// Attempts one queued write to fd1, which the caller must first make nonblocking.
    ///
    /// Partial writes, interruptions and backpressure retain the pending suffix.
    ///
    /// # Errors
    ///
    /// Returns a zero-length write or nonretryable report-channel failure.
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

    /// Whether every queued byte has been written.
    pub(super) fn empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Whether queued bytes reached the two-frame high-water mark.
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
    /// Takes a pipe made nonblocking by `prepare`, starting its raw byte count at zero.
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

    /// Reads at most one chunk when reporting has room, retaining interruptions for retry.
    ///
    /// EOF closes input normally; a read failure marks only this stream failed and keeps its count.
    ///
    /// # Errors
    ///
    /// Returns an unrepresentable byte count or report encoding failure.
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

    /// Whether EOF, a read failure or abandonment ended this input.
    pub(super) const fn closed(&self) -> bool {
        self.input.is_none()
    }

    /// Closes remaining input and marks it failed, preserving bytes already counted.
    pub(super) fn abandon(&mut self) {
        if self.input.take().is_some() {
            self.report.input_failed = true;
        }
    }
}

/// Retains one fragmented cancel frame independently of EOF.
#[derive(Default)]
pub(super) struct Control {
    bytes: [u8; 5],
    used: usize,
    closed: bool,
}

impl Control {
    /// Reads from fd3, which the caller must first make nonblocking.
    ///
    /// Returns true for each cancel and once for clean EOF. Partial frames, interruptions,
    /// backpressure and calls after clean EOF return false.
    ///
    /// # Errors
    ///
    /// Returns malformed control, truncated EOF or a nonretryable read failure.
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

/// Makes a command pipe nonblocking before the runner starts polling it.
///
/// # Errors
///
/// Returns a failed descriptor query or status update at the pipe stage.
pub(super) fn prepare(input: &File) -> Result<(), Cause> {
    nonblocking(input.as_raw_fd()).map_err(|error| Cause::io(Stage::Pipes, &error))
}

#[cfg(test)]
mod tests;
