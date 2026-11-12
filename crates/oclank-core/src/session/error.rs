//! Bounded diagnostics are screened before truncation so a cut cannot expose part of a credential.

use crate::redact::{Redactor, bounded, screened_cut};
use serde::Serialize;

/// The longest error message a record holds, in bytes, before it is
/// escaped; escaped and redacted, it stays far under the line bound.
pub(super) const MAX_ERROR_BYTES: usize = 4 * 1024;

/// `message` as an error record holds it: redacted whole, cut to
/// [`MAX_ERROR_BYTES`], and withheld when the cut leaves a credential's
/// shape. Redacting first matters, since a cut through a known value leaves
/// a part of it that no redaction recognizes. The record's `redacted` flag
/// then reports only the writer's own pass, which finds nothing more here.
pub(super) fn error_message(redactor: &Redactor, message: &str) -> String {
    let redacted = redactor.redact(message);
    screened_cut(redactor, &redacted, bounded(&redacted, MAX_ERROR_BYTES))
}

/// The bytes `value` takes as a record's JSON, before any spill; `usize::MAX`
/// for one that cannot be serialized, which no bound admits.
pub(super) fn recorded_len(value: &(impl Serialize + ?Sized)) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |json| json.len())
}
