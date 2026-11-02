//! Known-value and pattern redaction of credentials.
//!
//! Text that is persisted, displayed or sent passes through here first. Two
//! kinds of rule exist: known values, which are the credentials the tool
//! itself holds, and the well-known shapes of credentials. The claim is
//! bounded: a secret that is neither known nor shaped like one is not found.
//! Executable text is never altered; [`Redactor::finds_credential`] lets the
//! caller refuse it instead.

mod scan;
mod stream;

use std::borrow::Cow;
use std::fmt;

use scan::{Span, Spans};
pub use stream::StreamRedactor;

/// The shortest known value that is redacted; a shorter one would match
/// ordinary text.
pub const MIN_KNOWN_VALUE_BYTES: usize = 8;

/// The longest known value a redactor holds.
pub const MAX_KNOWN_VALUE_BYTES: usize = 4096;

/// The class of a redacted span, named in the replacement text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedactionKind {
    /// A credential the tool holds.
    KnownValue,
    /// A private key block.
    PrivateKey,
    /// A cloud access key id.
    CloudAccessKey,
    /// A vendor API key.
    ApiKey,
    /// A value assigned to a secret-looking name.
    Assignment,
}

impl RedactionKind {
    const fn marker(self) -> &'static str {
        match self {
            Self::KnownValue => "[REDACTED:credential]",
            Self::PrivateKey => "[REDACTED:private-key]",
            Self::CloudAccessKey => "[REDACTED:cloud-access-key]",
            Self::ApiKey => "[REDACTED:api-key]",
            Self::Assignment => "[REDACTED:secret-assignment]",
        }
    }
}

/// Why a value cannot be held as a known value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RedactError {
    /// Redacting so short a value would rewrite ordinary text.
    #[error("a known value must be at least {MIN_KNOWN_VALUE_BYTES} bytes")]
    TooShort,
    /// The value is longer than a rule may span.
    #[error("a known value must be at most {MAX_KNOWN_VALUE_BYTES} bytes")]
    TooLong,
}

/// A set of redaction rules: the patterns, plus known values.
#[derive(Clone, Default)]
pub struct Redactor {
    known: Vec<Box<[u8]>>,
}

impl fmt::Debug for Redactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Redactor")
            .field("known_values", &self.known.len())
            .finish()
    }
}

impl Redactor {
    /// A redactor with the patterns and no known values.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a credential whose appearance anywhere is to be redacted.
    ///
    /// # Errors
    ///
    /// Returns [`RedactError`] when the trimmed value is outside the bounds.
    pub fn add_known_value(&mut self, value: &str) -> Result<(), RedactError> {
        let value = value.trim();
        if value.len() < MIN_KNOWN_VALUE_BYTES {
            return Err(RedactError::TooShort);
        }
        if value.len() > MAX_KNOWN_VALUE_BYTES {
            return Err(RedactError::TooLong);
        }
        self.known.push(value.as_bytes().into());
        Ok(())
    }

    /// Replaces every credential in `text`, borrowing when there is none.
    #[must_use]
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let spans = self.scan(text, None).spans;
        if spans.is_empty() {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(replace(text, &spans))
        }
    }

    /// Whether `text` holds a known value or matches a credential pattern.
    #[must_use]
    pub fn finds_credential(&self, text: &str) -> bool {
        !self.scan(text, None).spans.is_empty()
    }

    /// Starts redacting a sequence of chunks.
    #[must_use]
    pub const fn stream(&self) -> StreamRedactor<'_> {
        StreamRedactor::new(self)
    }

    fn scan(&self, text: &str, before: Option<u8>) -> Spans {
        scan::scan(text.as_bytes(), before, &self.known)
    }
}

/// Copies `text` with each span replaced by its marker.
fn replace(text: &str, spans: &[Span]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for span in spans {
        out.push_str(&text[cursor..span.start]);
        out.push_str(span.kind.marker());
        cursor = span.end;
    }
    out.push_str(&text[cursor..]);
    out
}

#[cfg(test)]
mod tests;
