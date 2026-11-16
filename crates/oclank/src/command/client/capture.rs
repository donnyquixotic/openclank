//! The writer's screening context owns both collectors; publication remains with Core after release.

use std::time::Duration;

use oclank_core::capture::{CaptureCollector, CaptureContext, CaptureError, PreparedCapture};

use super::{Account, Collection, Released};

struct Stream<'a> {
    collector: CaptureCollector<'a>,
    failed: bool,
}

impl Stream<'_> {
    fn push(&mut self, bytes: &[u8]) {
        if self.collector.push(bytes).is_err() {
            self.failed = true;
        }
    }

    fn finish(self, input_failed: bool) -> Result<PreparedCapture, CaptureError> {
        if self.failed || input_failed {
            self.collector.fail()
        } else {
            self.collector.finish()
        }
    }
}

/// Independent stdout and stderr collection under one writer's screening rules.
pub(super) struct Streams<'a> {
    stdout: Stream<'a>,
    stderr: Stream<'a>,
}

impl<'a> Streams<'a> {
    /// Creates both collectors without borrowing the mutable writer or publishing files.
    ///
    /// # Errors
    ///
    /// Returns a capture-bound error before either stream receives input.
    pub(super) fn new(context: &'a CaptureContext) -> Result<Self, CaptureError> {
        Ok(Self {
            stdout: Stream {
                collector: context.collector()?,
                failed: false,
            },
            stderr: Stream {
                collector: context.collector()?,
                failed: false,
            },
        })
    }

    /// Accepts stdout bytes, retaining collection failure until finishing.
    pub(super) fn stdout(&mut self, bytes: &[u8]) {
        self.stdout.push(bytes);
    }
    /// Accepts stderr bytes independently of stdout.
    pub(super) fn stderr(&mut self, bytes: &[u8]) {
        self.stderr.push(bytes);
    }

    /// Prepares both streams without publication; input failures are ordered stdout, stderr.
    ///
    /// Each result independently carries any sample-preparation error.
    pub(super) fn finish(
        self,
        failed: [bool; 2],
    ) -> (
        Result<PreparedCapture, CaptureError>,
        Result<PreparedCapture, CaptureError>,
    ) {
        (self.stdout.finish(failed[0]), self.stderr.finish(failed[1]))
    }
}

impl Collection for Streams<'_> {
    type Released = Released;

    fn stdout(&mut self, bytes: &[u8]) {
        Self::stdout(self, bytes);
    }
    fn stderr(&mut self, bytes: &[u8]) {
        Self::stderr(self, bytes);
    }
    fn release(self, account: Account, duration: Duration) -> Released {
        let (stdout, stderr) = self.finish(account.input_failed());
        Released {
            account,
            stdout,
            stderr,
            duration,
        }
    }
}

#[cfg(test)]
mod tests;
