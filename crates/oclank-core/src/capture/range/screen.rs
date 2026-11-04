//! Canonical whole-view screening before committing any selected lines.

use super::{LineRange, MAX_OUTPUT_TEXT_BYTES, RangeCollector, lines::Lines};
use crate::capture::CaptureContext;
use crate::redact::{MAX_KNOWN_VALUE_BYTES, WITHHELD_MESSAGE};

use crate::capture::screened::{CHUNK_BYTES, PENDING_BYTES};

impl<'a> RangeCollector<'a> {
    pub(super) fn new(context: &'a CaptureContext, range: LineRange) -> Self {
        Self {
            context,
            stream: Some(context.redactor().stream()),
            stage: String::new(),
            known_tail: String::new(),
            lines: Lines::new(range, MAX_OUTPUT_TEXT_BYTES),
            withheld: false,
            failed: false,
        }
    }

    /// Accepts provisional UTF-8 without exposing text. Withholding replaces
    /// any earlier selection with the marker's current view.
    pub fn push(&mut self, mut text: &str) {
        while !text.is_empty() && !self.withheld && !self.failed {
            let cut = text.floor_char_boundary(CHUNK_BYTES - self.stage.len());
            if cut == 0 {
                self.flush(self.stage.len());
            } else {
                self.stage.push_str(&text[..cut]);
                text = &text[cut..];
                if self.stage.len() == CHUNK_BYTES {
                    self.flush(CHUNK_BYTES);
                }
            }
        }
    }

    fn flush(&mut self, cut: usize) {
        if cut == 0 {
            return;
        }
        if let Some(stream) = &mut self.stream {
            let text = stream.push(&self.stage[..cut]);
            self.stage.drain(..cut);
            if stream.held_bytes() > PENDING_BYTES {
                self.withhold();
            } else {
                self.select(&text);
            }
        }
    }

    fn select(&mut self, text: &str) {
        let prefix = text.ceil_char_boundary(text.len().min(MAX_KNOWN_VALUE_BYTES - 1));
        self.known_tail.push_str(&text[..prefix]);
        if self.context.redactor().holds_known(text)
            || self.context.redactor().holds_known(&self.known_tail)
        {
            self.withhold();
            return;
        }
        if text.len() > MAX_KNOWN_VALUE_BYTES - 1 {
            self.known_tail.clear();
            self.known_tail.push_str(
                &text[text.floor_char_boundary(text.len() - (MAX_KNOWN_VALUE_BYTES - 1))..],
            );
        } else {
            let cut = self.known_tail.floor_char_boundary(
                self.known_tail
                    .len()
                    .saturating_sub(MAX_KNOWN_VALUE_BYTES - 1),
            );
            self.known_tail.drain(..cut);
        }
        self.failed |= self.lines.push(text).is_none();
    }

    fn withhold(&mut self) {
        self.withheld = true;
        self.stream = None;
        self.stage.clear();
        self.known_tail.clear();
        self.lines = Lines::new(self.lines.range, MAX_OUTPUT_TEXT_BYTES);
        self.failed |= self.lines.push(WITHHELD_MESSAGE).is_none();
    }

    pub(super) fn finish_view(mut self) -> Option<(Lines, bool)> {
        if !self.withheld && !self.failed {
            self.flush(self.stage.len());
            if let Some(mut stream) = self.stream.take() {
                self.select(&stream.finish());
            }
        }
        (!self.failed).then_some((self.lines, self.withheld))
    }
}
