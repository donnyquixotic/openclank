//! Bounded tool-output sampling, from raw bytes to deferred screened UTF-8
//! samples. Raw samplers require presentation screening before use;
//! [`CaptureCollector`] applies the writer's rules before exposing samples.
//! Line ranges are selected from whole screened views. Publication and
//! durable capture state belong to the caller.

use std::collections::VecDeque;
use std::fmt;

mod decode;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
mod prepared;
mod range;
mod screened;
mod text;

pub use decode::Utf8Decoder;
pub use prepared::{PreparedInfo, TextSample};
pub use range::{
    InvalidLineRange, LineCountOverflow, LineRange, MAX_OUTPUT_LINES, MAX_OUTPUT_TEXT_BYTES,
    RangeCollector, RangeInfo, ScreenedRange,
};
pub use screened::{CaptureCollector, CaptureContext, PreparedCapture};
pub use text::{Utf8CaptureBuffer, Utf8Sample};

/// The default number of bytes kept at each end of an inline output sample.
pub const INLINE_END_BYTES: usize = 4 * 1024;

/// The default number of bytes kept at each end of a retained output stream.
pub const RETAINED_END_BYTES: usize = 8 * 1024 * 1024;

/// The maximum UTF-8 length of a composed tool-result field, including framing and markers.
pub const MAX_RESULT_BYTES: usize = 128 * 1024;

/// The longest omission marker includes twenty decimal digits for `u64`.
pub(crate) const MAX_MARKER_BYTES: usize = 46;

/// Why capture bounds, byte counting or UTF-8 validation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    /// The bounds and omission marker exceed the vector capacity limit.
    #[error("the capture bounds and omission marker exceed the vector capacity limit")]
    BoundOverflow,
    /// The input would exceed the range of the stream's byte counter.
    #[error("the capture stream exceeds the byte counter range")]
    CountOverflow,
    /// A sample violated the UTF-8 input invariant.
    #[error("capture text is not valid UTF-8")]
    InvalidText,
}

/// An in-memory head and rolling tail of one byte stream.
///
/// Bounds count source bytes, excluding the omission marker. Chunks and
/// retained boundaries need not be UTF-8. A publication failure must be
/// reported separately; collecting bytes does not prove they are durable.
pub struct CaptureBuffer {
    head_bound: usize,
    tail_bound: usize,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: u64,
}

impl fmt::Debug for CaptureBuffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CaptureBuffer")
            .field("head_bound", &self.head_bound)
            .field("tail_bound", &self.tail_bound)
            .field("bytes_total", &self.total)
            .field("bytes_omitted", &self.bytes_omitted())
            .finish_non_exhaustive()
    }
}

impl CaptureBuffer {
    /// Collects up to `head` initial bytes and `tail` final bytes, without
    /// allocating space until bytes arrive. Either bound may be zero.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::BoundOverflow`] when the bounds cannot be
    /// added or their sum plus the longest omission marker exceeds
    /// `isize::MAX`, the capacity limit of a byte vector.
    pub const fn new(head: usize, tail: usize) -> Result<Self, CaptureError> {
        let Some(bytes) = head.checked_add(tail) else {
            return Err(CaptureError::BoundOverflow);
        };
        if bytes > isize::MAX as usize - MAX_MARKER_BYTES {
            return Err(CaptureError::BoundOverflow);
        }
        Ok(Self {
            head_bound: head,
            tail_bound: tail,
            head: Vec::new(),
            tail: VecDeque::new(),
            total: 0,
        })
    }

    /// Adds `chunk`, dropping only bytes between the retained head and tail.
    ///
    /// # Errors
    ///
    /// Returns [`CaptureError::CountOverflow`] before changing anything if
    /// the byte count would exceed `u64`.
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), CaptureError> {
        let count = u64::try_from(chunk.len()).map_err(|_| CaptureError::CountOverflow)?;
        let total = self
            .total
            .checked_add(count)
            .ok_or(CaptureError::CountOverflow)?;
        let head_count = chunk.len().min(self.head_bound - self.head.len());
        self.head.extend_from_slice(&chunk[..head_count]);
        let rest = &chunk[head_count..];
        if self.tail_bound != 0 {
            let keep = rest.len().min(self.tail_bound);
            let rest = &rest[rest.len() - keep..];
            let room = self.tail_bound - rest.len();
            self.tail.drain(..self.tail.len().saturating_sub(room));
            self.tail.extend(rest);
        }
        self.total = total;
        Ok(())
    }

    /// The number of source bytes supplied, including discarded bytes.
    #[must_use]
    pub const fn bytes_total(&self) -> u64 {
        self.total
    }

    /// The number of source bytes discarded between the head and tail.
    #[must_use]
    pub fn bytes_omitted(&self) -> u64 {
        self.total - self.head.len() as u64 - self.tail.len() as u64
    }

    /// Returns the retained raw bytes, inserting one omission marker line
    /// between head and tail when bytes were discarded.
    ///
    /// The marker adds at most 46 bytes to the configured bounds. Newlines
    /// separate it from the retained parts even when a cut bisects a line.
    /// Screening must cover the source stream before sampling as well as
    /// this composed presentation; a sampled fragment alone cannot reveal
    /// a credential whose other bytes were discarded.
    #[must_use]
    pub fn into_bytes(mut self) -> Vec<u8> {
        let omitted = self.bytes_omitted();
        let marker = if omitted != 0 {
            format!("\n[oclank: {omitted} bytes omitted]\n")
        } else {
            String::new()
        };
        self.head.reserve_exact(marker.len() + self.tail.len());
        self.head.extend_from_slice(marker.as_bytes());
        self.head.extend(self.tail);
        self.head
    }
}

#[cfg(test)]
mod tests;
