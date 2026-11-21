//! Redaction of the configured provider keys: wherever OpenClank records,
//! shows or sends text, each key is replaced by [`MARKER`]. Nothing else is
//! rewritten, so every other text passes exactly as it is.

use std::borrow::Cow;
use std::fmt;
use std::ops::Deref;
use std::ops::Range;

use memchr::memmem;

/// The shortest key that is redacted; a shorter one would match ordinary
/// text.
pub const MIN_KEY_BYTES: usize = 8;

/// The longest key, which bounds what a stream holds back.
pub const MAX_KEY_BYTES: usize = 4096;

/// What a key is replaced by.
pub const MARKER: &str = "[REDACTED:credential]";

/// Why a value cannot be held as a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RedactError {
    /// Redacting so short a value would rewrite ordinary text.
    #[error("a key must be at least {MIN_KEY_BYTES} bytes")]
    TooShort,
    /// The value is longer than a stream may hold back.
    #[error("a key must be at most {MAX_KEY_BYTES} bytes")]
    TooLong,
}

/// The keys to redact.
#[derive(Clone, Default)]
pub struct Redactor {
    keys: Vec<Box<str>>,
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Redactor")
            .field("keys", &self.keys.len())
            .finish()
    }
}

impl Redactor {
    /// A redactor with no keys, which changes nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `key`, exactly as given, to what is replaced.
    ///
    /// # Errors
    ///
    /// Returns [`RedactError`] when `key` is outside the bounds.
    pub fn add_key(&mut self, key: &str) -> Result<(), RedactError> {
        if key.len() < MIN_KEY_BYTES {
            return Err(RedactError::TooShort);
        }
        if key.len() > MAX_KEY_BYTES {
            return Err(RedactError::TooLong);
        }
        self.keys.push(key.into());
        Ok(())
    }

    /// `text` with every key replaced, borrowed when it holds none.
    #[must_use]
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let spans = self.keys_in(text);
        if spans.is_empty() {
            return Cow::Borrowed(text);
        }
        let mut out = String::with_capacity(text.len());
        let mut cursor = 0;
        for span in spans {
            out.push_str(&text[cursor..span.start]);
            out.push_str(MARKER);
            cursor = span.end;
        }
        out.push_str(&text[cursor..]);
        Cow::Owned(out)
    }

    /// Whether `text` holds a key.
    #[must_use]
    pub fn finds_key(&self, text: &str) -> bool {
        self.first(text).is_some()
    }

    /// Starts redacting text that arrives in chunks.
    #[must_use]
    pub const fn stream(&self) -> StreamRedactor<&Self> {
        StreamRedactor::new(self)
    }

    /// Where the keys occur in `text`, in order and never overlapping, as
    /// [`Redactor::redact`] replaces them: at each point the earliest
    /// occurrence wins, and the longest key there.
    #[must_use]
    pub fn keys_in(&self, text: &str) -> Vec<Range<usize>> {
        let mut spans = Vec::new();
        let mut from = 0;
        while let Some(span) = self.first(&text[from..]) {
            spans.push(from + span.start..from + span.end);
            from += span.end;
        }
        spans
    }

    fn first(&self, text: &str) -> Option<Range<usize>> {
        self.keys
            .iter()
            .filter_map(|key| {
                memmem::find(text.as_bytes(), key.as_bytes()).map(|at| at..at + key.len())
            })
            .min_by_key(|span| (span.start, usize::MAX - span.end))
    }

    /// The length of the longest end of `text` that a key starts with but
    /// does not end with, which more text could still make a key.
    fn unfinished(&self, text: &str) -> usize {
        self.keys
            .iter()
            .filter_map(|key| {
                (1..key.len())
                    .rev()
                    .find(|&len| text.as_bytes().ends_with(&key.as_bytes()[..len]))
            })
            .max()
            .unwrap_or(0)
    }
}

/// Applies a [`Redactor`], borrowed or shared, across chunks, so a key
/// split between them is still replaced. Text is released as soon as no key
/// could still match it.
pub struct StreamRedactor<R> {
    redactor: R,
    held: String,
}

// Held text is exactly what may be a key, so it is never shown.
impl<R> fmt::Debug for StreamRedactor<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamRedactor")
            .field("held_bytes", &self.held.len())
            .finish_non_exhaustive()
    }
}

impl<R: Deref<Target = Redactor>> StreamRedactor<R> {
    /// Starts redacting with `redactor`.
    pub const fn new(redactor: R) -> Self {
        Self {
            redactor,
            held: String::new(),
        }
    }

    /// Feeds `chunk` and returns the redacted text now safe to release.
    pub fn push(&mut self, chunk: &str) -> String {
        self.held.push_str(chunk);
        let mut cut = self.held.len() - self.redactor.unfinished(&self.held);
        // The text held back can begin inside a whole key, and releasing
        // the start of that key alone would show part of it.
        if let Some(inside) = self
            .redactor
            .keys_in(&self.held)
            .into_iter()
            .find(|span| span.start < cut && cut < span.end)
        {
            cut = inside.start;
        }
        let out = self.redactor.redact(&self.held[..cut]).into_owned();
        self.held.drain(..cut);
        out
    }

    /// Releases everything still held.
    pub fn finish(&mut self) -> String {
        let out = self.redactor.redact(&self.held).into_owned();
        self.held.clear();
        out
    }
}

#[cfg(test)]
mod tests;
