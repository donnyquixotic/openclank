//! Screening what a provider sends before anything keeps it: credentials
//! hidden behind JSON escapes, serialization that would pass a bound, and
//! adapter error text that would cross the boundary unredacted.

use std::borrow::Cow;
use std::io;

use serde::Serialize;
use serde_json::Value;

use super::super::{ProviderError, UsageSeen};
use crate::redact::Redactor;

/// Whether any key or string inside `value` carries a credential in its
/// parsed or its decoded form: the serialized text alone can hide one behind
/// an escape, and a parsed string can itself hold an escape.
pub(super) fn carries_credential(redactor: &Redactor, value: &Value) -> bool {
    match value {
        Value::String(text) => hides_credential(redactor, text),
        Value::Array(items) => items.iter().any(|item| carries_credential(redactor, item)),
        Value::Object(fields) => fields.iter().any(|(key, field)| {
            hides_credential(redactor, key) || carries_credential(redactor, field)
        }),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

pub(super) use crate::redact::WITHHELD;

/// Whether `raw`, as it arrived or with its JSON escapes decoded, carries a
/// known credential value or a credential pattern. Each form can hide what
/// the other shows: an escape can split a value or a key, and decoding can
/// break a pattern the raw text matches.
#[must_use]
pub fn hides_credential(redactor: &Redactor, raw: &str) -> bool {
    redactor.finds_credential(raw) || redactor.finds_credential(&decoded(raw))
}

/// Whether a presentation copy of `raw` must be withheld: when it, as it
/// arrived or with its JSON escapes decoded, or, when it parses as JSON, any
/// key or string inside it, carries a known credential value or a
/// credential pattern.
#[must_use]
pub fn presentation_withheld(redactor: &Redactor, raw: &str) -> bool {
    let parsed = serde_json::from_str::<Value>(raw).ok();
    parsed.is_some_and(|value| carries_credential(redactor, &value))
        || hides_credential(redactor, raw)
}

/// What a presentation copy of `raw` may show: the text when
/// [`presentation_withheld`] passes it, and [`WITHHELD`] otherwise, so no
/// partial redaction of one form can leave a credential in the other.
pub(super) fn presentable(redactor: &Redactor, raw: &str) -> String {
    if presentation_withheld(redactor, raw) {
        WITHHELD.to_owned()
    } else {
        raw.to_owned()
    }
}

/// `cut`, a prefix of the screened text `whole`, or [`WITHHELD`] when the
/// cut removed anything and what is left carries a credential in either
/// form: a prefix can match what the whole did not, such as an assignment
/// whose closing quote the cut removed. Either way the writer's redaction
/// finds nothing in it.
pub(crate) fn screened_cut(redactor: &Redactor, whole: &str, cut: &str) -> String {
    if cut.len() < whole.len() && hides_credential(redactor, cut) {
        WITHHELD.to_owned()
    } else {
        cut.to_owned()
    }
}

/// `raw` with every JSON string escape decoded wherever it appears, valid
/// JSON or not, surrogate pairs combined. An escape that does not decode is
/// kept as it arrived.
fn decoded(raw: &str) -> Cow<'_, str> {
    if !raw.contains('\\') {
        return Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let (decoded, used) = escape(rest);
        out.push_str(&decoded);
        rest = &rest[used..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// The escape at the start of `text`, which begins with a backslash, and
/// how many bytes it took.
fn escape(text: &str) -> (Cow<'_, str>, usize) {
    let simple = |c: char| {
        Some(match c {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'b' => '\u{8}',
            'f' => '\u{c}',
            '"' | '\\' | '/' => c,
            _ => return None,
        })
    };
    let mut chars = text[1..].chars();
    match chars.next() {
        Some('u') => match unit(text, 2) {
            Some(high @ 0xD800..=0xDBFF) => match (text.get(6..8), unit(text, 8)) {
                (Some("\\u"), Some(low @ 0xDC00..=0xDFFF)) => {
                    let code = 0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00);
                    char::from_u32(code).map_or((Cow::Borrowed(&text[..12]), 12), |c| {
                        (Cow::Owned(c.to_string()), 12)
                    })
                }
                _ => (Cow::Borrowed(&text[..6]), 6),
            },
            Some(code) => char::from_u32(code).map_or((Cow::Borrowed(&text[..6]), 6), |c| {
                (Cow::Owned(c.to_string()), 6)
            }),
            None => (Cow::Borrowed(&text[..1]), 1),
        },
        Some(c) => simple(c).map_or_else(
            || (Cow::Borrowed(&text[..=c.len_utf8()]), 1 + c.len_utf8()),
            |decoded| (Cow::Owned(decoded.to_string()), 2),
        ),
        None => (Cow::Borrowed(text), text.len()),
    }
}

/// The four hexadecimal digits at `at` in `text`, as a UTF-16 unit.
fn unit(text: &str, at: usize) -> Option<u32> {
    let hex = text.get(at..at + 4)?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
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

/// An adapter's error with its text screened and the usage replaced by
/// `usage`, the assembler's own, which alone follows the finality rule. Text
/// that carries a credential in any form is withheld whole: redacting first
/// could cut a match short and hide what the rest still shows.
pub(super) fn screened_error(
    redactor: &Redactor,
    error: ProviderError,
    usage: UsageSeen,
) -> ProviderError {
    let screen = |text: String| presentable(redactor, &text);
    match error {
        ProviderError::Refused { reason } => ProviderError::Refused { reason },
        ProviderError::Unsupported { capability } => ProviderError::Unsupported {
            capability: screen(capability),
        },
        ProviderError::Status {
            code,
            retry_after,
            body_excerpt,
            ..
        } => ProviderError::Status {
            code,
            retry_after,
            body_excerpt: screen(body_excerpt),
            usage,
        },
        ProviderError::Transport { reason, .. } => ProviderError::Transport {
            reason: screen(reason),
            usage,
        },
        ProviderError::InvalidDelivery { reason, .. } => {
            ProviderError::InvalidDelivery { reason, usage }
        }
        ProviderError::Cancelled { .. } => ProviderError::Cancelled { usage },
    }
}
