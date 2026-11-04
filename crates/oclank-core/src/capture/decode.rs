//! Incremental lossy UTF-8 projection before output screening.

use std::fmt;

/// Projects arbitrary byte chunks like `String::from_utf8_lossy` on the
/// complete input, retaining at most three incomplete bytes between calls.
/// Emitted text is unredacted and must be screened before use.
#[derive(Default)]
pub struct Utf8Decoder {
    pending: [u8; 4],
    pending_len: usize,
    replaced: bool,
}

impl fmt::Debug for Utf8Decoder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Utf8Decoder")
            .field("pending_bytes", &self.pending_len)
            .field("replaced", &self.replaced)
            .finish_non_exhaustive()
    }
}

impl Utf8Decoder {
    pub(super) const fn replaced(&self) -> bool {
        self.replaced
    }

    /// Starts with no pending bytes or replacements.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pending: [0; 4],
            pending_len: 0,
            replaced: false,
        }
    }

    /// Emits valid text and replacement characters, holding a potentially
    /// incomplete final sequence for the next call. Emitted pieces borrow
    /// the input or temporary storage and cannot outlive the callback.
    ///
    /// # Errors
    ///
    /// Returns the callback's first error. A prefix may already have been
    /// emitted; discard the decoder rather than retrying that input.
    pub fn push<E>(
        &mut self,
        mut bytes: &[u8],
        mut emit: impl FnMut(&str) -> Result<(), E>,
    ) -> Result<(), E> {
        while self.pending_len != 0 && !bytes.is_empty() {
            self.pending[self.pending_len] = bytes[0];
            let len = self.pending_len + 1;
            let pending = self.pending;
            self.pending_len = 0;
            self.decode(&pending[..len], &mut emit)?;
            bytes = &bytes[1..];
        }
        self.decode(bytes, &mut emit)
    }

    /// Replaces an incomplete final sequence and returns whether any input
    /// needed replacement, including invalid sequences in earlier calls.
    ///
    /// # Errors
    ///
    /// Returns the callback's error while emitting the final replacement.
    pub fn finish<E>(self, mut emit: impl FnMut(&str) -> Result<(), E>) -> Result<bool, E> {
        if self.pending_len != 0 {
            emit("\u{fffd}")?;
        }
        Ok(self.replaced || self.pending_len != 0)
    }

    fn decode<E>(
        &mut self,
        bytes: &[u8],
        emit: &mut impl FnMut(&str) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut chunks = bytes.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            if !chunk.valid().is_empty() {
                emit(chunk.valid())?;
            }
            let invalid = chunk.invalid();
            if invalid.is_empty() {
                continue;
            }
            let incomplete = std::str::from_utf8(invalid)
                .err()
                .is_some_and(|error| error.error_len().is_none());
            if incomplete && chunks.peek().is_none() {
                self.pending[..invalid.len()].copy_from_slice(invalid);
                self.pending_len = invalid.len();
            } else {
                self.replaced = true;
                emit("\u{fffd}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
