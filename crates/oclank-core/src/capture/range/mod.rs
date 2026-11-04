//! Deferred retained-view screening and bounded line selection. Input must
//! already be UTF-8; this builder proves neither file ownership nor durable
//! capture validity, and the caller discards it if its input later fails.

use crate::capture::CaptureContext;
use crate::redact::{StreamRedactor, WITHHELD_MESSAGE};
use std::borrow::Cow;
use std::fmt;

mod lines;
mod screen;
#[expect(missing_docs, reason = "plain range metadata: names carry the meaning")]
mod types;
pub use types::{
    InvalidLineRange, LineCountOverflow, LineRange, MAX_OUTPUT_LINES, MAX_OUTPUT_TEXT_BYTES,
    RangeInfo,
};

/// A pending current-key view; no selected text is exposed before finish.
pub struct RangeCollector<'a> {
    context: &'a CaptureContext,
    stream: Option<StreamRedactor<'a>>,
    stage: String,
    known_tail: String,
    lines: lines::Lines,
    withheld: bool,
    failed: bool,
}

impl fmt::Debug for RangeCollector<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RangeCollector")
            .field("range", &self.lines.range)
            .field("view_withheld", &self.withheld)
            .finish_non_exhaustive()
    }
}

impl CaptureContext {
    /// Screens the entire UTF-8 view before committing an inclusive range.
    /// Transport splits do not change canonical screening or selected lines.
    #[must_use]
    pub fn range_collector(&self, range: LineRange) -> RangeCollector<'_> {
        RangeCollector::new(self, range)
    }
}

impl RangeCollector<'_> {
    /// Finishes screening and checks the selected excerpt whole again.
    ///
    /// # Errors
    ///
    /// Returns [`LineCountOverflow`] if the view's line count cannot fit.
    pub fn finish(self) -> Result<ScreenedRange, LineCountOverflow> {
        let context = self.context;
        let (lines, view_withheld) = self.finish_view().ok_or(LineCountOverflow)?;
        let total_lines = lines.total().ok_or(LineCountOverflow)?;
        let screened = context.redactor().screen(&lines.text);
        let sample_withheld = screened.len() > MAX_OUTPUT_TEXT_BYTES
            || (screened.as_ref() == WITHHELD_MESSAGE && screened.as_ref() != lines.text);
        let text = if screened.len() > MAX_OUTPUT_TEXT_BYTES {
            WITHHELD_MESSAGE.to_owned()
        } else {
            match screened {
                Cow::Borrowed(text) if text == lines.text => lines.text,
                text => text.into_owned(),
            }
        };
        Ok(ScreenedRange {
            text,
            info: RangeInfo {
                range: lines.range,
                total_lines,
                selected_to: lines.last_returned,
                truncated: lines.truncated,
                view_withheld,
                sample_withheld,
            },
        })
    }
}

/// An immutable bounded excerpt, separate from any file/publication proof.
pub struct ScreenedRange {
    text: String,
    info: RangeInfo,
}

impl fmt::Debug for ScreenedRange {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScreenedRange")
            .field("info", &self.info)
            .field("text_bytes", &self.text.len())
            .finish_non_exhaustive()
    }
}

impl ScreenedRange {
    /// Borrows text after whole-view and final-excerpt screening. Generated
    /// result framing must still be screened with this text as one field.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Borrows immutable whole-view and excerpt limits.
    #[must_use]
    pub const fn info(&self) -> &RangeInfo {
        &self.info
    }
}

#[cfg(test)]
mod tests;
