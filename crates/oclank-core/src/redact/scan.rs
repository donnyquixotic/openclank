//! The rules: one scan that finds complete matches and unfinished ones.
//!
//! The scan answers two questions at once because they are one walk over the
//! text: which spans match, and where the earliest match that more input
//! could still complete begins. That offset is what lets the stream redactor
//! release everything before it at once instead of holding a fixed tail.
//! Patterns are matched by hand: every walk is bounded and linear, and a
//! partial match has a meaning that a regular expression engine would hide.

use memchr::memmem;

use super::RedactionKind;

/// The longest span a pattern can match, in bytes.
pub(super) const MAX_RULE_SPAN: usize = 64 * 1024;

const BEGIN_KEY: &[u8] = b"-----BEGIN ";
const KEY_HEADER_END: &[u8] = b"PRIVATE KEY-----";
const END_KEY: &[u8] = b"-----END ";
const MAX_KEY_HEADER: usize = 80;

/// The shortest value that counts as assigned to a secret-looking name.
pub(super) const MIN_ASSIGNED_VALUE: usize = 16;

/// A token prefix and how long a tail makes it a credential.
struct Prefixed {
    prefix: &'static [u8],
    min_tail: usize,
    tail: fn(u8) -> bool,
    kind: RedactionKind,
}

const fn api_key(prefix: &'static [u8], min_tail: usize) -> Prefixed {
    Prefixed {
        prefix,
        min_tail,
        tail: is_key_char,
        kind: RedactionKind::ApiKey,
    }
}

const PREFIXED: &[Prefixed] = &[
    Prefixed {
        prefix: b"AKIA",
        min_tail: 16,
        tail: |b| b.is_ascii_uppercase() || b.is_ascii_digit(),
        kind: RedactionKind::CloudAccessKey,
    },
    api_key(b"sk-", 20),
    api_key(b"ghp_", 20),
    api_key(b"gho_", 20),
    api_key(b"ghu_", 20),
    api_key(b"ghs_", 20),
    api_key(b"ghr_", 20),
    api_key(b"github_pat_", 20),
    api_key(b"glpat-", 20),
    api_key(b"AIza", 20),
    api_key(b"xoxa-", 10),
    api_key(b"xoxb-", 10),
    api_key(b"xoxp-", 10),
    api_key(b"xoxr-", 10),
    api_key(b"xoxs-", 10),
];

/// Lowercase names whose assigned value is treated as a credential.
const SECRET_NAMES: &[&[u8]] = &[
    b"api_key",
    b"apikey",
    b"api-key",
    b"secret",
    b"token",
    b"password",
    b"passwd",
    b"private_key",
    b"access_key",
];

/// Lowercase words that mark an assigned value as a template, or as an
/// address rather than a secret.
const PLACEHOLDERS: &[&[u8]] = &[
    b"://",
    b"example",
    b"placeholder",
    b"your-",
    b"your_",
    b"changeme",
    b"redacted",
    b"xxxxxxxx",
];

/// A byte range of the scanned text to replace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Span {
    /// Where the rule began to match, which may precede `start`: a value is
    /// only a credential because of the name assigned to it.
    pub(super) anchor: usize,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) kind: RedactionKind,
}

/// What a scan found.
#[derive(Debug)]
pub(super) struct Spans {
    /// Complete matches, ordered, not overlapping.
    pub(super) spans: Vec<Span>,
    /// Where the earliest match more input could complete begins, or the
    /// text's length when no match is unfinished.
    pub(super) unfinished: usize,
}

/// Finds every credential in `text`. `before` is the byte preceding the
/// text, when the text continues an earlier chunk.
pub(super) fn scan(text: &[u8], before: Option<u8>, known: &[Box<[u8]>]) -> Spans {
    let mut scan = Scan {
        text,
        before,
        spans: Vec::new(),
        unfinished: text.len(),
    };
    for value in known {
        scan.known_value(value);
    }
    scan.private_keys();
    for rule in PREFIXED {
        scan.prefixed(rule);
    }
    let lowercase = text.to_ascii_lowercase();
    for name in SECRET_NAMES {
        scan.assignments(&lowercase, name);
    }
    Spans {
        spans: without_overlaps(scan.spans),
        unfinished: scan.unfinished,
    }
}

/// Applies the quoted whole-value assignment rule to decoded bytes without inserting quote syntax.
pub(crate) fn secret_assignment(name: &str, value: &str) -> bool {
    let lowercase = name.to_ascii_lowercase();
    SECRET_NAMES
        .iter()
        .any(|secret| lowercase.as_bytes().ends_with(secret))
        && !value.bytes().any(|byte| byte.is_ascii_whitespace())
        && assigned_credential(value.as_bytes())
}

/// Orders spans, the longest first at each start, and drops any span that
/// begins inside the one before it.
fn without_overlaps(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_by_key(|span| (span.start, std::cmp::Reverse(span.end)));
    let mut kept: Vec<Span> = Vec::with_capacity(spans.len());
    for span in spans {
        match kept.last_mut() {
            Some(last) if span.start < last.end => {
                last.end = last.end.max(span.end);
                last.anchor = last.anchor.min(span.anchor);
            }
            _ => kept.push(span),
        }
    }
    kept
}

struct Scan<'a> {
    text: &'a [u8],
    before: Option<u8>,
    spans: Vec<Span>,
    unfinished: usize,
}

impl Scan<'_> {
    fn push(&mut self, start: usize, end: usize, kind: RedactionKind) {
        self.spans.push(Span {
            anchor: start,
            start,
            end,
            kind,
        });
    }

    fn mark_unfinished(&mut self, start: usize) {
        self.unfinished = self.unfinished.min(start);
    }

    /// Where the longest tail of the text that begins `needle`, but does not
    /// finish it, starts. Ignoring case can only hold text back longer.
    fn partial_start(&self, needle: &[u8]) -> Option<usize> {
        let longest = needle.len().saturating_sub(1).min(self.text.len());
        (1..=longest).rev().find_map(|len| {
            let start = self.text.len() - len;
            self.text[start..]
                .eq_ignore_ascii_case(&needle[..len])
                .then_some(start)
        })
    }

    fn mark_partial(&mut self, needle: &[u8]) {
        if let Some(start) = self.partial_start(needle) {
            self.mark_unfinished(start);
        }
    }

    fn known_value(&mut self, value: &[u8]) {
        for start in memmem::find_iter(self.text, value) {
            self.push(start, start + value.len(), RedactionKind::KnownValue);
        }
        self.mark_partial(value);
    }

    /// A key block runs through its `END` line, or to the rule span when no
    /// end appears, so that a truncated key is still covered.
    fn private_keys(&mut self) {
        for start in memmem::find_iter(self.text, BEGIN_KEY) {
            let header_end = (start + MAX_KEY_HEADER).min(self.text.len());
            match memmem::find(&self.text[start..header_end], KEY_HEADER_END) {
                Some(at) => self.private_key_body(start, start + at + KEY_HEADER_END.len()),
                None if header_end == self.text.len() => self.mark_unfinished(start),
                None => {}
            }
        }
        self.mark_partial(BEGIN_KEY);
    }

    fn private_key_body(&mut self, start: usize, body: usize) {
        let limit = (start + MAX_RULE_SPAN).min(self.text.len());
        let cut_off = limit < start + MAX_RULE_SPAN;
        let line_end = memmem::find(&self.text[body..limit], END_KEY).and_then(|at| {
            let end_line = body + at;
            memmem::find(&self.text[end_line..limit], b"\n").map(|len| end_line + len)
        });
        if line_end.is_none() && cut_off {
            self.mark_unfinished(start);
        }
        let end = line_end.unwrap_or_else(|| self.char_boundary_from(limit));
        self.push(start, end, RedactionKind::PrivateKey);
    }

    /// The first character boundary at or after `at`: the span limit is a
    /// byte count, and a span must end where the text can be cut.
    fn char_boundary_from(&self, at: usize) -> usize {
        let continuation = self.text[at..]
            .iter()
            .take_while(|b| **b & 0b1100_0000 == 0b1000_0000)
            .count();
        at + continuation
    }

    fn is_token_start(&self, at: usize) -> bool {
        let before = at
            .checked_sub(1)
            .map_or(self.before, |i| Some(self.text[i]));
        !before.is_some_and(is_key_char)
    }

    fn prefixed(&mut self, rule: &Prefixed) {
        for start in memmem::find_iter(self.text, rule.prefix) {
            if !self.is_token_start(start) {
                continue;
            }
            let tail = start + rule.prefix.len();
            let limit = (start + MAX_RULE_SPAN).min(self.text.len());
            let end = tail
                + self.text[tail..limit]
                    .iter()
                    .take_while(|b| (rule.tail)(**b))
                    .count();
            if end == self.text.len() && end < start + MAX_RULE_SPAN {
                self.mark_unfinished(start);
            }
            if end - tail >= rule.min_tail {
                self.push(start, end, rule.kind);
            }
        }
        let partial = self.partial_start(rule.prefix);
        if let Some(start) = partial.filter(|start| self.is_token_start(*start)) {
            self.mark_unfinished(start);
        }
    }

    fn assignments(&mut self, lowercase: &[u8], name: &[u8]) {
        for start in memmem::find_iter(lowercase, name) {
            self.assignment(start, start + name.len());
        }
        self.mark_partial(name);
    }

    /// Walks `name [quote] [spaces] (= or :) [spaces] value`, where the name
    /// must end at `after`. The whole walk stays inside the rule span from
    /// the name, so a name followed by endless blanks is released instead of
    /// held.
    fn assignment(&mut self, name_start: usize, after: usize) {
        let limit = name_start + MAX_RULE_SPAN;
        let text = &self.text[..limit.min(self.text.len())];
        let can_grow = text.len() < limit;
        let skip_spaces = |from: usize| {
            let blanks = text[from..]
                .iter()
                .take_while(|b| matches!(b, b' ' | b'\t'));
            from + blanks.count()
        };
        if text
            .get(after)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            return;
        }
        let quoted_name = usize::from(matches!(text.get(after), Some(b'"' | b'\'')));
        let operator = skip_spaces(after + quoted_name);
        match text.get(operator) {
            None if can_grow => self.mark_unfinished(name_start),
            Some(b'=' | b':') => {
                let value = Assigned {
                    name_start,
                    text,
                    can_grow,
                };
                self.assigned_value(&value, skip_spaces(operator + 1));
            }
            None | Some(_) => {}
        }
    }

    fn assigned_value(&mut self, value: &Assigned<'_>, start: usize) {
        let Some(quote @ (b'"' | b'\'')) = value.text.get(start).copied() else {
            self.bare_value(value, start);
            return;
        };
        let inside = start + 1;
        match close_of(value.text, inside, quote) {
            Close::At(end) => {
                let text = &value.text[inside..end];
                if !text.iter().any(u8::is_ascii_whitespace) {
                    self.push_assigned(value, inside, end);
                }
            }
            Close::EndOfLine => self.bare_value(value, inside),
            Close::EndOfText => {
                if value.can_grow {
                    self.mark_unfinished(value.name_start);
                }
                self.bare_value(value, inside);
            }
        }
    }

    fn bare_value(&mut self, value: &Assigned<'_>, start: usize) {
        let run = value.text[start..].iter().take_while(|b| is_key_char(**b));
        let end = start + run.count();
        if end == value.text.len() && value.can_grow {
            self.mark_unfinished(value.name_start);
        }
        self.push_assigned(value, start, end);
    }

    fn push_assigned(&mut self, value: &Assigned<'_>, start: usize, end: usize) {
        let text = &value.text[start..end];
        if assigned_credential(text) {
            self.spans.push(Span {
                anchor: value.name_start,
                start,
                end,
                kind: RedactionKind::Assignment,
            });
        }
    }
}

/// Bare and quoted assignment scans share the same minimum length and placeholder exclusions.
fn assigned_credential(value: &[u8]) -> bool {
    value.len() >= MIN_ASSIGNED_VALUE && !is_placeholder(value)
}

/// A value being read after a secret-looking name.
struct Assigned<'a> {
    name_start: usize,
    /// The text up to the rule span's limit.
    text: &'a [u8],
    /// Whether more input could still extend the walk.
    can_grow: bool,
}

/// Where a quoted value stops.
enum Close {
    At(usize),
    EndOfLine,
    EndOfText,
}

/// A quoted value is bounded by its line: a stray quote must not swallow the
/// text after it.
fn close_of(text: &[u8], from: usize, quote: u8) -> Close {
    let mut at = from;
    while let Some(&byte) = text.get(at) {
        match byte {
            b'\\' if text.get(at + 1) != Some(&b'\n') => at += 2,
            b'\\' | b'\n' => return Close::EndOfLine,
            _ if byte == quote => return Close::At(at),
            _ => at += 1,
        }
    }
    Close::EndOfText
}

fn is_placeholder(value: &[u8]) -> bool {
    if matches!(value.first(), Some(b'$' | b'<' | b'{' | b'%')) {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    PLACEHOLDERS
        .iter()
        .any(|word| memmem::find(&lower, word).is_some())
}

const fn is_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'/' | b'+' | b'.')
}
