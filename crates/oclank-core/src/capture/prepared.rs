//! Screened sample metadata, separate from the opaque publication proof.

use std::fmt;

/// Screened text and its presentation-byte sampling metadata.
#[derive(PartialEq, Eq)]
pub struct TextSample {
    pub text: String,
    /// Screened presentation bytes excluded by the head/tail cuts.
    pub omitted_bytes: u64,
    /// Screening withheld this sample or its source stream deliberately.
    pub withheld: bool,
}

impl fmt::Debug for TextSample {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TextSample")
            .field("text_bytes", &self.text.len())
            .field("omitted_bytes", &self.omitted_bytes)
            .field("withheld", &self.withheld)
            .finish_non_exhaustive()
    }
}

/// A collection result awaiting publication, with independent input and
/// presentation facts. Nothing here proves payload durability.
#[derive(Debug, PartialEq, Eq)]
pub struct PreparedInfo {
    /// Raw accepted bytes; a lower bound after failure.
    pub bytes_total: u64,
    pub failed: bool,
    /// Observed source bytes required lossy UTF-8 replacement.
    pub replaced: bool,
    pub inline: TextSample,
    pub retained: TextSample,
}
