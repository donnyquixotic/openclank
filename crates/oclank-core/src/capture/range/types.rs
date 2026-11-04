//! Validated retained-view ranges and immutable result metadata.

/// At most this many retained-view lines may be requested at once.
pub const MAX_OUTPUT_LINES: u64 = 2_000;
/// The selected text budget before final result framing and screening.
pub const MAX_OUTPUT_TEXT_BYTES: usize = 64 * 1024;

/// An inclusive retained-view line range, counted from one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineRange {
    from: u64,
    to: u64,
}

/// A zero, reversed or over-bound retained-view line range.
#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("request 1 to {MAX_OUTPUT_LINES} lines, starting at line 1 or later")]
pub struct InvalidLineRange;

impl LineRange {
    /// Validates both endpoints and the shared requested-line bound.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidLineRange`] for zero, reversed or over-bound ranges.
    pub fn new(from: u64, to: u64) -> Result<Self, InvalidLineRange> {
        if from > 0
            && to
                .checked_sub(from)
                .is_some_and(|span| span < MAX_OUTPUT_LINES)
        {
            Ok(Self { from, to })
        } else {
            Err(InvalidLineRange)
        }
    }

    /// The first requested line, from one.
    #[must_use]
    pub const fn from_line(self) -> u64 {
        self.from
    }

    /// The last requested line, inclusive.
    #[must_use]
    pub const fn to_line(self) -> u64 {
        self.to
    }

    pub(super) fn contains(self, line: u64) -> bool {
        (self.from..=self.to).contains(&line)
    }
}

/// Limits of the current screened view and its selected excerpt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeInfo {
    pub range: LineRange,
    /// Terminal LF creates no additional empty line.
    pub total_lines: u64,
    /// Last line contributing bytes before final excerpt screening.
    pub selected_to: Option<u64>,
    /// The text byte bound cut the excerpt; its last line may be partial.
    pub truncated: bool,
    /// The entire current view became the withholding marker.
    pub view_withheld: bool,
    /// Final excerpt screening withheld the selected text.
    pub sample_withheld: bool,
}

/// A current view exceeded the representable line count.
#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("the screened view exceeds the line counter range")]
pub struct LineCountOverflow;
