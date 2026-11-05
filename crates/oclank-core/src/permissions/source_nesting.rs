//! Bounded event preflight refuses unsafe structural nesting before TOML tree construction.

use toml_parser::parser::{Event, EventKind, RecursionGuard, ValidateWhitespace, parse_document};
use toml_parser::{ParseError, Source};

/// Raw bytes per current source, including ignored content, comments and whitespace.
pub const MAX_POLICY_SOURCE_BYTES: usize = 1_048_576;

// Dotted keys and inline recursion otherwise multiply the parser's separate limits.
const MAX_STRUCTURE_SCORE: usize = 80;

/// A source cannot safely proceed to tree construction; no input text is retained.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SourceNestingError {
    /// The raw source exceeds one MiB before tokenization.
    #[error("source exceeds the raw byte bound")]
    TooLarge,
    /// Invalid syntax or excessive cumulative structural nesting.
    #[error("source syntax or nesting failed near byte {offset:?}")]
    Syntax {
        /// UTF-8 byte offset when the parser supplied one.
        offset: Option<usize>,
    },
}

/// Checks bounded source nesting without building a recursive TOML value tree.
///
/// The structural score is at most 80. Inline keyed values add their component
/// count; document assignments charge two per ancestor and one for the final key,
/// allowing existing array-of-table ancestors. Array elements add one.
/// Absolute headers charge two per component, including ordinary headers, to
/// bound possible array-of-table ancestors without building another semantic tree.
/// Some well-formed deep documents therefore refuse, including ignored values.
/// A successful preflight still requires the strict TOML tree parser and complete
/// source validation; it grants no policy authority.
///
/// # Errors
///
/// Refuses excessive raw bytes, parser errors or a structural score above 80.
pub fn check_source_nesting(text: &str) -> Result<(), SourceNestingError> {
    if text.len() > MAX_POLICY_SOURCE_BYTES {
        return Err(SourceNestingError::TooLarge);
    }
    let source = Source::new(text);
    let tokens = source.lex().into_vec();
    let mut state = Preflight::new();
    let mut receive = |event| state.receive(event);
    let mut receiver = ValidateWhitespace::new(&mut receive, source);
    let mut receiver = RecursionGuard::new(&mut receiver, 80);
    let mut parser_failure = None;
    let mut errors = |error: ParseError| {
        parser_failure.get_or_insert_with(|| error.unexpected().map(|span| span.start()));
    };
    parse_document(&tokens, &mut receiver, &mut errors);
    if let Some(offset) = state.failure.map(Some).or(parser_failure) {
        return Err(SourceNestingError::Syntax { offset });
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Container {
    Document,
    Table,
    Array,
}

#[derive(Clone, Copy)]
struct Frame {
    score: usize,
    container: Container,
}

impl Frame {
    const ROOT: Self = Self {
        score: 0,
        container: Container::Document,
    };

    const fn next_value(self) -> usize {
        match self.container {
            Container::Document | Container::Table => self.score,
            Container::Array => self.score + 1,
        }
    }
}

struct Preflight {
    current: Frame,
    parents: [Frame; MAX_STRUCTURE_SCORE],
    count: usize,
    keys: usize,
    value: usize,
    failure: Option<usize>,
}

impl Preflight {
    const fn new() -> Self {
        Self {
            current: Frame::ROOT,
            parents: [Frame::ROOT; MAX_STRUCTURE_SCORE],
            count: 0,
            keys: 0,
            value: 0,
            failure: None,
        }
    }

    fn receive(&mut self, event: Event) {
        if self.failure.is_some() {
            return;
        }
        let offset = event.span().start();
        match event.kind() {
            EventKind::StdTableOpen | EventKind::ArrayTableOpen => self.keys = 0,
            EventKind::StdTableClose | EventKind::ArrayTableClose => {
                self.current = Frame {
                    score: self.keys * 2,
                    container: Container::Document,
                };
                self.value = self.current.score;
                self.keys = 0;
                self.check(offset);
            }
            EventKind::SimpleKey => self.keys += 1,
            EventKind::KeyValSep => {
                let charge = match self.current.container {
                    Container::Document => self.keys.saturating_sub(1) * 2 + 1,
                    Container::Table | Container::Array => self.keys,
                };
                self.value = self.current.score + charge;
                self.keys = 0;
                self.check(offset);
            }
            EventKind::InlineTableOpen => self.open(Container::Table, offset),
            EventKind::ArrayOpen => self.open(Container::Array, offset),
            EventKind::InlineTableClose | EventKind::ArrayClose => {
                if let Some(index) = self.count.checked_sub(1) {
                    self.count = index;
                    self.current = self.parents[index];
                    self.value = self.current.next_value();
                } else {
                    self.failure = Some(offset);
                }
            }
            EventKind::Scalar => self.check(offset),
            EventKind::ValueSep => self.value = self.current.next_value(),
            EventKind::KeySep
            | EventKind::Whitespace
            | EventKind::Comment
            | EventKind::Newline
            | EventKind::Error => {}
        }
    }

    const fn check(&mut self, offset: usize) {
        if self.value > MAX_STRUCTURE_SCORE {
            self.failure = Some(offset);
        }
    }

    fn open(&mut self, container: Container, offset: usize) {
        self.check(offset);
        if self.failure.is_some() {
            return;
        }
        let Some(parent) = self.parents.get_mut(self.count) else {
            self.failure = Some(offset);
            return;
        };
        *parent = self.current;
        self.count += 1;
        self.current = Frame {
            score: self.value,
            container,
        };
        self.value = self.current.next_value();
    }
}

#[cfg(test)]
mod tests;
