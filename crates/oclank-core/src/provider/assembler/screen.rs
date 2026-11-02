//! Screening what a provider sends before anything keeps it: credentials
//! hidden behind JSON escapes, serialization that would pass a bound, and
//! adapter error text that would cross the boundary unredacted.

use std::borrow::Cow;
use std::io;

use serde::Serialize;
use serde_json::Value;

use super::super::{ProviderError, UsageSeen};
use crate::redact::Redactor;

/// Whether any key or string inside `value`, decoded, carries a known
/// credential value or a credential pattern. The serialized text alone can
/// hide one behind an escape, or split one a newline joins.
pub(super) fn carries_credential(redactor: &Redactor, value: &Value) -> bool {
    match value {
        Value::String(text) => redactor.finds_credential(text),
        Value::Array(items) => items.iter().any(|item| carries_credential(redactor, item)),
        Value::Object(fields) => fields.iter().any(|(key, field)| {
            redactor.finds_credential(key) || carries_credential(redactor, field)
        }),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// `raw` with every JSON string escape decoded wherever it appears, valid
/// JSON or not, so that a presentation copy shows, and redacts, what the
/// escapes spell. An escape that does not decode is kept as it arrived.
pub(super) fn decoded(raw: &str) -> Cow<'_, str> {
    if !raw.contains('\\') {
        return Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Some(decoded) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(decoded);
                } else {
                    out.push_str("\\u");
                    out.push_str(&hex);
                }
            }
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    Cow::Owned(out)
}

/// A writer that refuses to hold more than its cap, so a serialization that
/// would pass a bound stops before the bytes past it exist.
struct Capped {
    bytes: Vec<u8>,
    cap: usize,
}

impl io::Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + buf.len() > self.cap {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `value` serialized, or `None` when it would pass `cap` bytes or does not
/// serialize.
pub(super) fn serialized_within<T: Serialize>(value: &T, cap: usize) -> Option<String> {
    let mut writer = Capped {
        bytes: Vec::new(),
        cap,
    };
    serde_json::to_writer(&mut writer, value).ok()?;
    String::from_utf8(writer.bytes).ok()
}

/// An adapter's error with its text redacted and the usage replaced by
/// `usage`, the assembler's own, which alone follows the finality rule.
pub(super) fn screened_error(
    redactor: &Redactor,
    error: ProviderError,
    usage: UsageSeen,
) -> ProviderError {
    let redact = |text: String| redactor.redact(&text).into_owned();
    match error {
        ProviderError::Refused { reason } => ProviderError::Refused { reason },
        ProviderError::Unsupported { capability } => ProviderError::Unsupported {
            capability: redact(capability),
        },
        ProviderError::Status {
            code,
            retry_after,
            body_excerpt,
            ..
        } => ProviderError::Status {
            code,
            retry_after,
            body_excerpt: redact(body_excerpt),
            usage,
        },
        ProviderError::Transport { reason, .. } => ProviderError::Transport {
            reason: redact(reason),
            usage,
        },
        ProviderError::InvalidDelivery { reason, .. } => {
            ProviderError::InvalidDelivery { reason, usage }
        }
        ProviderError::Cancelled { .. } => ProviderError::Cancelled { usage },
    }
}
