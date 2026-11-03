//! Screening provider-controlled text whole. A credential can hide behind a
//! JSON escape or inside a parsed JSON string, and a cut can leave part of
//! one that nothing recognizes, so a presentation copy is checked in every
//! form it is held in and is either kept, cut where the check allows, or
//! withheld whole; it is never redacted in part.

use std::borrow::Cow;

use serde_json::Value;

use super::{Redactor, WITHHELD};

/// Whether any key or string inside `value` carries a credential in its
/// parsed or its decoded form: the serialized text alone can hide one behind
/// an escape, and a parsed string can itself hold an escape.
pub(crate) fn carries_credential(redactor: &Redactor, value: &Value) -> bool {
    match value {
        Value::String(text) => hides_credential(redactor, text),
        Value::Array(items) => items.iter().any(|item| carries_credential(redactor, item)),
        Value::Object(fields) => fields.iter().any(|(key, field)| {
            hides_credential(redactor, key) || carries_credential(redactor, field)
        }),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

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
pub(crate) fn presentable(redactor: &Redactor, raw: &str) -> String {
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

/// `text` cut to at most `max` bytes at a character boundary.
pub(crate) fn bounded(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max)]
}
