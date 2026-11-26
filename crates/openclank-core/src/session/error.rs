//! Error messages as records hold them: redacted, then bounded.

use crate::redact::Redactor;

/// The longest error message a record holds, in bytes.
pub(super) const MAX_ERROR_BYTES: usize = 4 * 1024;

/// `message` as an error record holds it: redacted whole, then cut to
/// [`MAX_ERROR_BYTES`] at a character boundary. Redacting first matters,
/// since a cut through a key leaves a part of it that redaction no longer
/// recognizes.
pub(super) fn error_message(redactor: &Redactor, message: &str) -> String {
    let redacted = redactor.redact(message);
    redacted[..redacted.floor_char_boundary(MAX_ERROR_BYTES)].to_owned()
}
