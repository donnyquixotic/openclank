//! One-attempt capture reservations under the session writer's lock. A
//! reservation owns the screened value and excludes other writer access.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use super::{WriteError, Writer};
use crate::capture::PreparedCapture;
use crate::record::{Capture, CaptureStream, Op, Record, RecordBody};

mod publication;
pub use publication::{
    CapturePublicationFailure, CapturePublicationStage, PublishedCapture, PublishedInfo,
};

/// One of the two engine-named capture payloads for an operation.
#[expect(missing_docs, reason = "plain variants: names carry the meaning")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// A refused reservation that performs no capture I/O and exposes no sample.
#[derive(Debug, thiserror::Error)]
pub enum CapturePublishError {
    /// The prepared value was screened under a different context.
    #[error("capture screening context differs from the writer")]
    ContextMismatch,
    /// This stream was already reserved, including an abandoned reservation.
    #[error("capture stream was already finalized")]
    AlreadyFinalized,
    /// The operation already has an outcome in this writer's session.
    #[error("capture operation is already settled")]
    AlreadySettled,
    /// The record writer is damaged; reservation must not begin.
    #[error(transparent)]
    Writer(#[from] WriteError),
}

/// A single-use reservation created after collection ends, owning screened
/// text and keeping its writer and lock exclusively borrowed for publication.
/// Dropping it finalizes the stream without a file.
#[must_use = "dropping the reservation finalizes the stream without publishing"]
pub struct ReservedCapture<'a> {
    writer: &'a mut Writer,
    op: Op,
    stream: OutputStream,
    prepared: PreparedCapture,
}

impl fmt::Debug for ReservedCapture<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReservedCapture")
            .field("session", &self.writer.session())
            .field("op", &self.op)
            .field("stream", &self.stream)
            .field("bytes_total", &self.prepared.info().bytes_total)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
pub(super) struct Publications {
    epoch: Arc<()>,
    attempted: BTreeSet<(Op, OutputStream)>,
    settled: BTreeMap<Op, Option<Capture>>,
}

impl Publications {
    pub(super) fn resumed(records: &[Record]) -> Self {
        Self {
            epoch: Arc::new(()),
            attempted: BTreeSet::new(),
            settled: records
                .iter()
                .filter_map(|record| match &record.body {
                    RecordBody::ToolOutcome(outcome) => Some((outcome.op, outcome.capture)),
                    _ => None,
                })
                .collect(),
        }
    }

    pub(super) fn settle(&mut self, op: Op, capture: Option<Capture>) {
        self.settled.insert(op, capture);
    }

    pub(super) fn stream(&self, op: Op, stream: OutputStream) -> Option<CaptureStream> {
        self.settled
            .get(&op)
            .copied()
            .flatten()
            .map(|capture| match stream {
                OutputStream::Stdout => capture.stdout,
                OutputStream::Stderr => capture.stderr,
            })
    }

    pub(super) fn is_settled(&self, op: Op) -> bool {
        self.settled.contains_key(&op)
    }

    fn begin(&mut self, op: Op, stream: OutputStream) -> Result<(), CapturePublishError> {
        if self.settled.contains_key(&op) {
            return Err(CapturePublishError::AlreadySettled);
        }
        if !self.attempted.insert((op, stream)) {
            return Err(CapturePublishError::AlreadyFinalized);
        }
        Ok(())
    }
}

impl Writer {
    /// Shares screening rules without borrowing the mutable record writer.
    #[must_use]
    pub fn capture_context(&self) -> crate::capture::CaptureContext {
        crate::capture::CaptureContext::new(Arc::clone(&self.redactor))
    }

    /// Reserves one prepared stream, validating its context before exposing
    /// text or performing capture I/O. Every successful reservation consumes
    /// that operation/stream's sole attempt, including empty or abandoned ones.
    ///
    /// # Errors
    ///
    /// Returns [`CapturePublishError`] for a different screening context,
    /// repeated/settled operation or damaged record writer, without reserving it.
    pub fn reserve_capture(
        &mut self,
        op: Op,
        stream: OutputStream,
        prepared: PreparedCapture,
    ) -> Result<ReservedCapture<'_>, CapturePublishError> {
        self.check_usable()?;
        if !prepared.matches_context(&self.capture_context()) {
            return Err(CapturePublishError::ContextMismatch);
        }
        self.captures.begin(op, stream)?;
        Ok(ReservedCapture {
            writer: self,
            op,
            stream,
            prepared,
        })
    }
}
