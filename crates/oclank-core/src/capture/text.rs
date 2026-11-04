//! UTF-8 sampling before the composed presentation is screened. Bounds and
//! omissions count text bytes, independently of the original raw source.

use std::fmt;

use super::{CaptureBuffer, CaptureError};

/// Accepts UTF-8 text and moves sampled boundaries inward to avoid partial
/// characters. The caller must screen input and the final composed sample.
pub struct Utf8CaptureBuffer(CaptureBuffer);

impl fmt::Debug for Utf8CaptureBuffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("Utf8CaptureBuffer")
            .field(&self.0)
            .finish()
    }
}

/// Retained UTF-8 text with any omission marker. It carries no proof of
/// screening or publication.
pub struct Utf8Sample {
    text: String,
    omitted_bytes: u64,
}

impl fmt::Debug for Utf8Sample {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Utf8Sample")
            .field("text_bytes", &self.text.len())
            .field("omitted_bytes", &self.omitted_bytes)
            .finish_non_exhaustive()
    }
}

impl Utf8Sample {
    /// Borrows the complete composed sample, which still requires screening.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Counts omitted input-text bytes, including incomplete boundary characters.
    #[must_use]
    pub const fn omitted_bytes(&self) -> u64 {
        self.omitted_bytes
    }

    /// Transfers the composed text to its whole-sample screening step.
    #[must_use]
    pub fn into_text(self) -> String {
        self.text
    }
}

impl Utf8CaptureBuffer {
    pub(super) const fn composed_bound(&self) -> usize {
        self.0.head_bound + self.0.tail_bound + super::MAX_MARKER_BYTES
    }

    pub(super) fn clear(&mut self) {
        self.0.head.clear();
        self.0.tail.clear();
        self.0.total = 0;
    }

    /// Sets byte bounds for both ends, excluding the omission marker.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::BoundOverflow`] when the bounds plus the
    /// longest marker cannot fit a byte vector.
    pub fn new(head: usize, tail: usize) -> Result<Self, CaptureError> {
        CaptureBuffer::new(head, tail).map(Self)
    }

    /// Adds valid text; transport decoding and redaction happen before this step.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::CountOverflow`] before mutation when the
    /// input-text byte counter would overflow.
    pub fn push(&mut self, text: &str) -> Result<(), CaptureError> {
        self.0.push(text.as_bytes())
    }

    /// Counts all UTF-8 input bytes, rather than raw transport bytes.
    #[must_use]
    pub const fn bytes_total(&self) -> u64 {
        self.0.bytes_total()
    }

    /// Composes the sample, trimming partial boundary characters inward.
    /// An input that fits both bounds together remains whole.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::InvalidText`] if the composed sample fails
    /// UTF-8 validation; no source bytes are included in that error.
    pub fn finish(self) -> Result<Utf8Sample, CaptureError> {
        let mut buffer = self.0;
        let omitted_bytes = if buffer.bytes_omitted() == 0 {
            buffer.head.reserve_exact(buffer.tail.len());
            buffer.head.extend(buffer.tail);
            0
        } else {
            let end = std::str::from_utf8(&buffer.head)
                .map_or_else(|error| error.valid_up_to(), str::len);
            buffer.head.truncate(end);
            let tail = Vec::from(buffer.tail);
            let start = tail
                .iter()
                .position(|byte| byte & 0xc0 != 0x80)
                .unwrap_or(tail.len());
            let omitted = buffer.total - buffer.head.len() as u64 - (tail.len() - start) as u64;
            let marker = format!("\n[oclank: {omitted} bytes omitted]\n");
            buffer.head.reserve_exact(marker.len() + tail.len() - start);
            buffer.head.extend_from_slice(marker.as_bytes());
            buffer.head.extend_from_slice(&tail[start..]);
            omitted
        };
        let text = String::from_utf8(buffer.head).map_err(|_| CaptureError::InvalidText)?;
        Ok(Utf8Sample {
            text,
            omitted_bytes,
        })
    }
}

#[cfg(test)]
mod tests;
