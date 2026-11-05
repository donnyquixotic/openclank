//! Bounded event preflight refuses unsafe structural nesting before TOML tree construction.

use std::cell::Cell;

use toml_parser::decoder::Encoding;
use toml_parser::parser::{
    EventKind, EventReceiver, RecursionGuard, ValidateWhitespace, parse_document,
};
use toml_parser::{ErrorSink, ParseError, Source, Span};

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
    let parser_failure = Cell::new(None);
    let mut state = Preflight::new(&parser_failure);
    let mut receiver = ValidateWhitespace::new(&mut state, source);
    let mut receiver = RecursionGuard::new(&mut receiver, 80);
    let mut errors = |error: ParseError| {
        if parser_failure.get().is_none() {
            parser_failure.set(Some(SourceNestingError::Syntax {
                offset: error.unexpected().map(|span| span.start()),
            }));
        }
    };
    parse_document(&tokens, &mut receiver, &mut errors);
    if let Some(error) = state
        .failure
        .map(|offset| SourceNestingError::Syntax {
            offset: Some(offset),
        })
        .or_else(|| parser_failure.get())
    {
        return Err(error);
    }
    if state.count != 0 {
        return Err(SourceNestingError::Syntax {
            offset: Some(text.len()),
        });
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

struct Preflight<'a> {
    parser_failure: &'a Cell<Option<SourceNestingError>>,
    current: Frame,
    parents: [Frame; MAX_STRUCTURE_SCORE],
    count: usize,
    keys: usize,
    value: usize,
    failure: Option<usize>,
}

impl<'a> Preflight<'a> {
    const fn new(parser_failure: &'a Cell<Option<SourceNestingError>>) -> Self {
        Self {
            parser_failure,
            current: Frame::ROOT,
            parents: [Frame::ROOT; MAX_STRUCTURE_SCORE],
            count: 0,
            keys: 0,
            value: 0,
            failure: None,
        }
    }

    fn receive(&mut self, kind: EventKind, offset: usize) {
        if self.failed() {
            return;
        }
        match kind {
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
            EventKind::KeySep | EventKind::Whitespace | EventKind::Comment | EventKind::Newline => {
            }
            EventKind::Error => self.failure = Some(offset),
        }
    }

    const fn check(&mut self, offset: usize) {
        if self.value > MAX_STRUCTURE_SCORE {
            self.failure = Some(offset);
        }
    }

    const fn failed(&self) -> bool {
        self.failure.is_some() || self.parser_failure.get().is_some()
    }

    fn open(&mut self, container: Container, offset: usize) {
        self.check(offset);
        if self.failed() {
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

impl EventReceiver for Preflight<'_> {
    fn std_table_open(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::StdTableOpen, span.start());
    }

    fn std_table_close(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::StdTableClose, span.start());
    }

    fn array_table_open(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::ArrayTableOpen, span.start());
    }

    fn array_table_close(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::ArrayTableClose, span.start());
    }

    fn inline_table_open(&mut self, span: Span, _error: &mut dyn ErrorSink) -> bool {
        self.receive(EventKind::InlineTableOpen, span.start());
        !self.failed()
    }

    fn inline_table_close(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::InlineTableClose, span.start());
    }

    fn array_open(&mut self, span: Span, _error: &mut dyn ErrorSink) -> bool {
        self.receive(EventKind::ArrayOpen, span.start());
        !self.failed()
    }

    fn array_close(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::ArrayClose, span.start());
    }

    fn simple_key(&mut self, span: Span, _encoding: Option<Encoding>, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::SimpleKey, span.start());
    }

    fn key_val_sep(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::KeyValSep, span.start());
    }

    fn scalar(&mut self, span: Span, _encoding: Option<Encoding>, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::Scalar, span.start());
    }

    fn value_sep(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::ValueSep, span.start());
    }

    fn error(&mut self, span: Span, _error: &mut dyn ErrorSink) {
        self.receive(EventKind::Error, span.start());
    }
}

#[cfg(test)]
mod tests;
