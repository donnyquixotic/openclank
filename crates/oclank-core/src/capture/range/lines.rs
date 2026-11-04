//! Pending retained-view line selection, independent of transport splits.

use super::LineRange;

/// Pending selection keeps a UTF-8 prefix while counting the whole view.
pub(super) struct Lines {
    pub(super) range: LineRange,
    max_bytes: usize,
    pub(super) text: String,
    completed: u64,
    suffix: bool,
    pub(super) last_returned: Option<u64>,
    pub(super) truncated: bool,
}

impl Lines {
    pub(super) const fn new(range: LineRange, max_bytes: usize) -> Self {
        Self {
            range,
            max_bytes,
            text: String::new(),
            completed: 0,
            suffix: false,
            last_returned: None,
            truncated: false,
        }
    }

    pub(super) fn push(&mut self, text: &str) -> Option<()> {
        for part in text.split_inclusive('\n') {
            let line = self.completed.checked_add(1)?;
            if !self.truncated && self.range.contains(line) {
                let take = part.floor_char_boundary(self.max_bytes - self.text.len());
                self.text.push_str(&part[..take]);
                self.truncated |= take < part.len();
                if take != 0 {
                    self.last_returned = Some(line);
                }
            }
            self.suffix = !part.ends_with('\n');
            if !self.suffix {
                self.completed = line;
            }
        }
        Some(())
    }

    pub(super) fn total(&self) -> Option<u64> {
        self.completed.checked_add(u64::from(self.suffix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_count_overflow_is_refused_before_collecting_more_text() {
        let mut lines = Lines::new(LineRange::new(1, 1).unwrap(), 10);
        lines.completed = u64::MAX;
        assert_eq!(lines.total(), Some(u64::MAX));
        assert_eq!(lines.push("next\n"), None);
        assert_eq!(lines.text, "");
        let context = crate::capture::CaptureContext::new(std::sync::Arc::new(
            crate::redact::Redactor::new(),
        ));
        let mut collector = context.range_collector(LineRange::new(1, 1).unwrap());
        collector.lines.completed = u64::MAX;
        collector.push("next\n");
        assert!(collector.finish().is_err());
    }
}
