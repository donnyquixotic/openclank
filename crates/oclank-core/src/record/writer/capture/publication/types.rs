//! Publication metadata and typed failures, without a claim about an outcome record.

use std::fmt;
use std::io;

use crate::capture::TextSample;
use crate::record::CaptureStream;

/// The file-system boundary at which publication failed.
#[expect(missing_docs, reason = "plain variants: names carry the meaning")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapturePublicationStage {
    Inspect,
    Create,
    Write,
    Length,
    FileSync,
    Rename,
    DirectorySync,
}

impl fmt::Display for CapturePublicationStage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Inspect => "name inspection",
            Self::Create => "creation",
            Self::Write => "write",
            Self::Length => "length check",
            Self::FileSync => "file sync",
            Self::Rename => "rename",
            Self::DirectorySync => "directory sync",
        };
        formatter.write_str(name)
    }
}

/// A capture-only failure: no payload bytes are committed, and the record
/// writer remains usable. Its diagnostic still needs result-field screening.
#[derive(thiserror::Error)]
#[error("capture publication failed during {stage}")]
pub struct CapturePublicationFailure {
    pub(super) stage: CapturePublicationStage,
    pub(super) source: io::Error,
}

impl fmt::Debug for CapturePublicationFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CapturePublicationFailure")
            .field("stage", &self.stage)
            .field("error_kind", &self.source.kind())
            .finish_non_exhaustive()
    }
}

impl CapturePublicationFailure {
    /// Identifies the failed publication boundary.
    #[must_use]
    pub const fn stage(&self) -> CapturePublicationStage {
        self.stage
    }
}

/// Immutable capture metadata after a publication attempt. A positive retained
/// count proves both payload syncs; it does not prove an outcome was appended.
#[must_use = "publication facts and failures belong in the tool outcome"]
#[derive(Debug)]
pub struct PublishedCapture {
    pub(super) info: PublishedInfo,
}

impl PublishedCapture {
    /// Borrows publication facts without permitting mutation before outcome use.
    #[must_use]
    pub const fn info(&self) -> &PublishedInfo {
        &self.info
    }
}

/// Independent raw-source, committed-payload and inline-result facts.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Debug)]
pub struct PublishedInfo {
    pub capture: CaptureStream,
    pub inline: TextSample,
    /// Observed source bytes required lossy UTF-8 replacement.
    pub replaced: bool,
    /// Screening withheld the stream or either sample deliberately.
    pub withheld: bool,
    /// Any candidate file is uncommitted when this is present.
    pub failure: Option<CapturePublicationFailure>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_keep_the_cause_typed_without_formatting_its_text() {
        let failure = CapturePublicationFailure {
            stage: CapturePublicationStage::Write,
            source: io::Error::other("private-output-fragment"),
        };
        assert!(!format!("{failure:?} {failure}").contains("private-output-fragment"));
        assert_eq!(
            std::error::Error::source(&failure).unwrap().to_string(),
            "private-output-fragment"
        );
    }
}
