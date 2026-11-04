//! Appended outcome facts and typed failures from capture result assembly.

use std::fmt;

use crate::record::{
    Appended, CapturePublicationFailure, CaptureResultError, OutputStream, WriteError,
};

/// Capture-only I/O causes, independent of the operation's error and exit.
#[derive(Debug, Default)]
pub struct CaptureFailures {
    pub stdout: Option<CapturePublicationFailure>,
    pub stderr: Option<CapturePublicationFailure>,
}

/// The recorded outcome and capture-only causes retained by its caller.
pub struct CapturedAppended {
    pub appended: Appended,
    pub failures: CaptureFailures,
}

impl fmt::Debug for CapturedAppended {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CapturedAppended")
            .field("seq", &self.appended.seq)
            .field("failures", &self.failures)
            .finish_non_exhaustive()
    }
}

/// Why a captured outcome was not appended.
#[derive(Debug, thiserror::Error)]
pub enum CaptureOutcomeErrorKind {
    /// No receipt text or metadata enters a record on a provenance mismatch.
    #[error("capture receipt does not belong to this outcome's {0:?}")]
    ForeignReceipt(OutputStream),
    /// This operation already has an outcome, including one read on reopen.
    #[error("capture operation is already settled")]
    AlreadySettled,
    /// A fresh result must be inline; no earlier payload is read implicitly.
    #[error("captured outcome requires a fresh inline result")]
    SpilledResult,
    /// Protected-prefix and capture-text formatting failed before record I/O.
    #[error(transparent)]
    Formatting(#[from] CaptureResultError),
    /// The initial writer check or record append failed.
    #[error(transparent)]
    Writer(#[from] WriteError),
}

/// A refused or failed append that preserves capture-only typed causes too.
#[derive(Debug, thiserror::Error)]
#[error("{kind}")]
pub struct CaptureOutcomeError {
    #[source]
    pub kind: CaptureOutcomeErrorKind,
    pub failures: CaptureFailures,
}
