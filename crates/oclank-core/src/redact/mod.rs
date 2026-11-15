//! Known-value and pattern redaction of credentials.
//!
//! Text that is persisted, displayed or sent passes through here first. Two
//! kinds of rule exist: known values, which are the credentials the tool
//! itself holds, and the well-known shapes of credentials. The claim is
//! bounded: a secret that is neither known nor shaped like one is not found.
//! Executable text is never altered; [`Redactor::finds_credential`] lets the
//! caller refuse it instead.

mod scan;
mod screen;
mod stream;

use std::borrow::Cow;
use std::fmt;

use memchr::memmem;

pub(crate) use scan::secret_assignment;
use scan::{Span, Spans};
pub(crate) use screen::{bounded, carries_credential, presentable, screened_cut};
pub use screen::{hides_credential, presentation_withheld};
pub use stream::StreamRedactor;

/// The shortest known value that is redacted; a shorter one would match
/// ordinary text.
pub const MIN_KNOWN_VALUE_BYTES: usize = 8;

/// The longest known value, which bounds what a stream must hold back.
pub const MAX_KNOWN_VALUE_BYTES: usize = 4096;

/// What a presentation copy shows, whole, in place of text that carried a
/// credential in any form.
pub const WITHHELD: &str = "[withheld: it carried a credential]";

/// What [`Redactor::screen`] shows in place of a whole message that
/// redaction could not clear; too short to hold a known value.
pub const WITHHELD_MESSAGE: &str = "[!]";

/// Every replacement text placed in shown or recorded text. No key may be
/// part of one, so that no replacement can recreate a key.
pub const MARKERS: [&str; 6] = [
    RedactionKind::KnownValue.marker(),
    RedactionKind::PrivateKey.marker(),
    RedactionKind::CloudAccessKey.marker(),
    RedactionKind::ApiKey.marker(),
    RedactionKind::Assignment.marker(),
    WITHHELD,
];

/// The class of a redacted span, named in the replacement text.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedactionKind {
    /// A credential the tool holds.
    KnownValue,
    PrivateKey,
    CloudAccessKey,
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
        self.add_known_spelling(value.trim())
    }

    /// Adds `value` exactly as given, without the trim of
    /// [`Redactor::add_known_value`], so that a spelling with surrounding
    /// whitespace is withheld as it is.
    ///
    /// # Errors
    ///
    /// Returns [`RedactError`] when `value` is outside the bounds.
    pub fn add_known_spelling(&mut self, value: &str) -> Result<(), RedactError> {
        if value.len() < MIN_KNOWN_VALUE_BYTES {
            return Err(RedactError::TooShort);
        }
        if value.len() > MAX_KNOWN_VALUE_BYTES {
            return Err(RedactError::TooLong);
        }
        self.known.push(value.as_bytes().into());
        Ok(())
    }

    /// One whole message as it may be shown: redacted, or
    /// [`WITHHELD_MESSAGE`] in its place when a known value still occurs
    /// after redaction, as when a replacement and the text beside it spell
    /// one.
    #[must_use]
    pub fn screen<'a>(&self, message: &'a str) -> Cow<'a, str> {
        let redacted = self.redact(message);
        if self.holds_known(&redacted) {
            Cow::Borrowed(WITHHELD_MESSAGE)
        } else {
            redacted
        }
    }

    /// One line as it may be written, its line ending part of what is
    /// screened, since a held spelling can end with one: the screened line
    /// ending in a line feed, or [`WITHHELD_MESSAGE`] and a line feed.
    #[must_use]
    pub fn screen_line(&self, line: &str) -> String {
        let mut screened = self.screen(&format!("{line}\n")).into_owned();
        // Redaction can take the line feed with a value that ended in one;
        // the one put back is checked like the rest.
        if !screened.ends_with('\n') {
            screened.push('\n');
            if self.holds_known(&screened) {
                screened = WITHHELD_MESSAGE.to_owned() + "\n";
            }
        }
        screened
    }

    /// Checks literal accepted spellings after a presentation transformation.
    pub(crate) fn holds_known(&self, text: &str) -> bool {
        self.known
            .iter()
            .any(|value| memmem::find(text.as_bytes(), value).is_some())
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
        self.finds_credential_bytes(text.as_bytes())
    }

    /// Whether native bytes hold a known value or match a credential pattern without text conversion.
    #[must_use]
    pub fn finds_credential_bytes(&self, bytes: &[u8]) -> bool {
        !scan::scan(bytes, None, &self.known).spans.is_empty()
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
