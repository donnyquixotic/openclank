//! A command's combined output or an MCP tool's result, redacted as it
//! arrives: the first and last parts for the model, and the first 8 MB
//! saved for `read_output`.

use crate::redact::{Redactor, StreamRedactor};
use std::ops::Deref;

/// About this much of a command's output or an MCP tool's result reaches
/// the model, half from its start and half from its end; `list`, `glob`
/// and `grep` show at most this much, in whole lines from the start.
pub(crate) const SHOWN_BYTES: usize = 30_000;

/// At most this much output is saved.
const SAVED_BYTES: usize = 8 * 1024 * 1024;

/// Collects one command's output or MCP tool's result from raw chunks,
/// redacting it with a borrowed or shared [`Redactor`].
pub(crate) struct OutputCollector<R> {
    /// The start of a character the last chunk cut, at most three bytes.
    pending: Vec<u8>,
    redaction: StreamRedactor<R>,
    saved: String,
    /// The last part, kept between [`SHOWN_BYTES`] / 2 and twice that.
    tail: String,
    /// Redacted bytes released so far.
    total: usize,
}

/// What a command printed, or an MCP tool returned.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct CommandOutput {
    /// What the model sees, with a note where the middle was cut.
    pub(crate) shown: String,
    /// The output to save, up to 8 MB, when `shown` was cut.
    pub(crate) saved: Option<String>,
    /// How many bytes were printed, redacted, in all.
    pub(crate) printed: usize,
}

impl CommandOutput {
    /// Whether [`Self::saved`] holds all that was printed.
    pub(crate) const fn saved_whole(&self) -> bool {
        self.printed <= SAVED_BYTES
    }
}

impl<R: Deref<Target = Redactor>> OutputCollector<R> {
    pub(crate) const fn new(redactor: R) -> Self {
        Self {
            pending: Vec::new(),
            redaction: StreamRedactor::new(redactor),
            saved: String::new(),
            tail: String::new(),
            total: 0,
        }
    }

    /// Adds `bytes`, which may end inside a character.
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        let text = self.decode(bytes);
        let released = self.redaction.push(&text);
        self.keep(&released);
    }

    /// The output kept so far, redacted: its first 8 MB.
    pub(crate) fn saved(&self) -> &str {
        &self.saved
    }

    /// Ends the output; an unfinished character becomes U+FFFD.
    pub(crate) fn finish(mut self) -> CommandOutput {
        let mut released = self.redaction.push(&String::from_utf8_lossy(&self.pending));
        released.push_str(&self.redaction.finish());
        self.keep(&released);
        let half = SHOWN_BYTES / 2;
        if self.total <= SHOWN_BYTES {
            return CommandOutput {
                shown: self.saved,
                saved: None,
                printed: self.total,
            };
        }
        let head = &self.saved[..self.saved.floor_char_boundary(half)];
        let tail = &self.tail[self
            .tail
            .ceil_char_boundary(self.tail.len().saturating_sub(half))..];
        let omitted = self.total - head.len() - tail.len();
        CommandOutput {
            shown: format!("{head}\n[{omitted} bytes of output omitted]\n{tail}"),
            saved: Some(self.saved),
            printed: self.total,
        }
    }

    /// The text `bytes` complete, holding back a character they cut.
    fn decode(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut text = String::with_capacity(self.pending.len());
        let mut held = 0;
        let mut chunks = self.pending.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            text.push_str(chunk.valid());
            let invalid = chunk.invalid();
            if chunks.peek().is_none() && (1..=3).contains(&invalid.len()) {
                held = invalid.len();
            } else if !invalid.is_empty() {
                text.push(char::REPLACEMENT_CHARACTER);
            }
        }
        self.pending.drain(..self.pending.len() - held);
        text
    }

    fn keep(&mut self, released: &str) {
        self.total += released.len();
        let room = SAVED_BYTES - self.saved.len();
        self.saved
            .push_str(&released[..released.floor_char_boundary(room)]);
        self.tail.push_str(released);
        if self.tail.len() > SHOWN_BYTES {
            let cut = self
                .tail
                .ceil_char_boundary(self.tail.len() - SHOWN_BYTES / 2);
            self.tail.drain(..cut);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(chunks: &[&[u8]]) -> CommandOutput {
        let redactor = Redactor::new();
        let mut output = OutputCollector::new(&redactor);
        for chunk in chunks {
            output.push(chunk);
        }
        output.finish()
    }

    #[test]
    fn short_output_is_shown_whole_and_not_saved() {
        let output = collect(&[b"ok\n", b"done\n"]);
        assert_eq!(output.shown, "ok\ndone\n");
        assert_eq!(output.saved, None);
    }

    #[test]
    fn a_character_split_between_chunks_arrives_whole() {
        let euro = "€".as_bytes();
        let output = collect(&[&euro[..1], &euro[1..2], &euro[2..], b"\xff!", b"\xe2"]);
        assert_eq!(output.shown, "€\u{FFFD}!\u{FFFD}");
    }

    #[test]
    fn long_output_shows_its_start_and_end_and_saves_the_rest() {
        let lines: Vec<String> = (0..10_000).map(|n| format!("line {n}\n")).collect();
        let chunks: Vec<&[u8]> = lines.iter().map(String::as_bytes).collect();
        let output = collect(&chunks);
        let whole = lines.concat();
        assert!(output.shown.starts_with("line 0\nline 1\n"));
        assert!(output.shown.ends_with("line 9998\nline 9999\n"));
        assert!(output.shown.len() <= SHOWN_BYTES + 64);
        let omitted = whole.len() - SHOWN_BYTES;
        assert!(
            output
                .shown
                .contains(&format!("\n[{omitted} bytes of output omitted]\n"))
        );
        assert_eq!(output.saved, Some(whole));
    }

    #[test]
    fn at_most_eight_megabytes_are_saved() {
        let chunk = vec![b'x'; 1024 * 1024];
        let chunks: Vec<&[u8]> = (0..9).map(|_| chunk.as_slice()).collect();
        let output = collect(&chunks);
        assert_eq!(output.saved.map(|saved| saved.len()), Some(SAVED_BYTES));
        assert!(
            output
                .shown
                .contains(&format!("[{} bytes", 9 * 1024 * 1024 - SHOWN_BYTES))
        );
    }

    #[test]
    fn a_provider_key_is_redacted_even_across_chunks_and_the_cut() {
        let key = "canary-provider-value-7d3e";
        let mut redactor = Redactor::new();
        redactor.add_key(key).unwrap();
        let filler = "y".repeat(SHOWN_BYTES / 2 - 10);
        let text = format!("{filler}{key}{}{key}\n", "z".repeat(SHOWN_BYTES));
        let mut output = OutputCollector::new(&redactor);
        for chunk in text.as_bytes().chunks(7) {
            output.push(chunk);
        }
        let output = output.finish();
        assert!(!output.shown.contains("provider-value"));
        assert!(!output.saved.unwrap().contains("provider-value"));
    }
}
