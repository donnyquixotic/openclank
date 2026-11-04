//! Receipt-bound tool outcomes with bounded, screened result text. Capture
//! facts and failures remain separate from the operation's execution facts.

use super::Writer;
use crate::record::{Capture, OutputStream, PublishedCapture, RecordBody, Spill, ToolOutcome};

#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod types;
pub use types::{CaptureFailures, CaptureOutcomeError, CaptureOutcomeErrorKind, CapturedAppended};

impl Writer {
    /// Appends an outcome from its two publication receipts, preserving every
    /// execution field. Result framing is screened and bounded independently
    /// of stdout/stderr retention; typed capture causes remain in the return.
    /// The screened inline prefix stays whole; only added capture text is sampled.
    ///
    /// # Errors
    ///
    /// Refuses foreign/stale/swapped receipts, settled operations, damaged
    /// writers, an already-spilled result or an over-bound protected prefix
    /// before record I/O. Formatting failure also writes nothing; append
    /// failure damages Writer normally.
    pub fn append_captured_outcome(
        &mut self,
        mut outcome: ToolOutcome,
        stdout: PublishedCapture,
        stderr: PublishedCapture,
    ) -> Result<CapturedAppended, CaptureOutcomeError> {
        let valid = self.validate_receipts(outcome.op, &stdout, &stderr);
        let stdout = stdout.into_info();
        let stderr = stderr.into_info();
        let result = valid.and_then(|()| {
            let prefix = std::mem::replace(&mut outcome.result, Spill::Inline(String::new()));
            match prefix {
                Spill::Inline(prefix) => self
                    .format_capture_result(outcome.op, prefix, &stdout, &stderr)
                    .map_err(CaptureOutcomeErrorKind::from),
                Spill::Spilled(_) => Err(CaptureOutcomeErrorKind::SpilledResult),
            }
        });
        let failures = CaptureFailures {
            stdout: stdout.failure,
            stderr: stderr.failure,
        };
        let text = match result {
            Ok(text) => text,
            Err(kind) => return Err(CaptureOutcomeError { kind, failures }),
        };
        outcome.capture = Some(Capture {
            stdout: stdout.capture,
            stderr: stderr.capture,
        });
        outcome.result = Spill::Inline(text);
        match self.append(RecordBody::ToolOutcome(outcome)) {
            Ok(appended) => Ok(CapturedAppended { appended, failures }),
            Err(source) => Err(CaptureOutcomeError {
                kind: source.into(),
                failures,
            }),
        }
    }

    fn validate_receipts(
        &self,
        op: crate::record::Op,
        stdout: &PublishedCapture,
        stderr: &PublishedCapture,
    ) -> Result<(), CaptureOutcomeErrorKind> {
        self.check_usable()?;
        if self.captures.is_settled(op) {
            return Err(CaptureOutcomeErrorKind::AlreadySettled);
        }
        for (stream, receipt) in [
            (OutputStream::Stdout, stdout),
            (OutputStream::Stderr, stderr),
        ] {
            if !receipt.belongs_to(self, op, stream) {
                return Err(CaptureOutcomeErrorKind::ForeignReceipt(stream));
            }
        }
        Ok(())
    }
}
