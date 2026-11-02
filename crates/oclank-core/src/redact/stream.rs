//! Redaction of text that arrives in chunks.

use std::fmt;

use super::{Redactor, replace};

/// Applies a [`Redactor`] across chunks, so a secret split by a chunk
/// boundary is still caught.
///
/// Text is released as soon as no rule could still match it, so ordinary
/// prose passes straight through and only the start of what may be a
/// credential waits for the next chunk.
pub struct StreamRedactor<'a> {
    redactor: &'a Redactor,
    held: String,
    /// The last byte released, because a pattern depends on what precedes it.
    before: Option<u8>,
    changed: bool,
}

// Held text is exactly what may be a credential, so it is never shown.
impl fmt::Debug for StreamRedactor<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamRedactor")
            .field("held_bytes", &self.held.len())
            .field("changed", &self.changed)
            .finish_non_exhaustive()
    }
}

impl<'a> StreamRedactor<'a> {
    pub(super) const fn new(redactor: &'a Redactor) -> Self {
        Self {
            redactor,
            held: String::new(),
            before: None,
            changed: false,
        }
    }

    /// Feeds `chunk` and returns the redacted text now safe to release.
    pub fn push(&mut self, chunk: &str) -> String {
        self.held.push_str(chunk);
        let found = self.redactor.scan(&self.held, self.before);
        // Walking back keeps every span whole: holding one can pull the cut
        // back across the span before it.
        let cut = found
            .spans
            .iter()
            .rev()
            .fold(found.unfinished, |cut, span| {
                if span.end > cut {
                    cut.min(span.anchor)
                } else {
                    cut
                }
            });
        let released = found.spans.partition_point(|span| span.end <= cut);
        let released = &found.spans[..released];
        let out = replace(&self.held[..cut], released);
        self.changed |= !released.is_empty();
        self.before = self.held.as_bytes()[..cut].last().copied().or(self.before);
        self.held.drain(..cut);
        out
    }

    /// Releases everything still held.
    pub fn finish(&mut self) -> String {
        let found = self.redactor.scan(&self.held, self.before);
        let out = replace(&self.held, &found.spans);
        self.changed |= !found.spans.is_empty();
        self.held.clear();
        out
    }

    /// Whether any released text differs from its input, which a record
    /// has to say.
    #[must_use]
    pub const fn changed(&self) -> bool {
        self.changed
    }
}
