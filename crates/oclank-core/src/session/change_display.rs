//! The display of a change an edit or a write is about to make, as a prompt
//! shows it and the front-end receives it: screened, then bounded at a line
//! boundary with a final line saying how many lines were left out.

use crate::redact::{Redactor, screened_cut};

/// The longest display, in UTF-8 bytes, its closing line included.
pub(super) const MAX_DISPLAY_BYTES: usize = 16 * 1024;

/// Room kept for the closing line, which a line count of any size fits.
const NOTE_RESERVE: usize = 64;

/// `raw` redacted and, when longer than [`MAX_DISPLAY_BYTES`], cut after the
/// last whole line that leaves room for `[… N more lines not shown]`.
pub(super) fn change_display(redactor: &Redactor, raw: &str) -> String {
    let screened = redactor.redact(raw);
    if screened.len() <= MAX_DISPLAY_BYTES {
        return screened.into_owned();
    }
    let budget = MAX_DISPLAY_BYTES - NOTE_RESERVE;
    let mut shown = 0;
    let mut lines = screened.split_inclusive('\n');
    let mut kept = 0;
    for line in lines.by_ref() {
        if shown + line.len() > budget {
            break;
        }
        shown += line.len();
        kept += 1;
    }
    let omitted = screened.split_inclusive('\n').count() - kept;
    // A cut can leave a credential's shape the whole text did not have.
    let mut display = screened_cut(redactor, &screened, &screened[..shown]);
    if !display.is_empty() && !display.ends_with('\n') {
        display.push('\n');
    }
    format!("{display}[… {omitted} more lines not shown]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_within_the_bound_is_only_screened() {
        let mut redactor = Redactor::new();
        redactor.add_known_value("sk-known-value-1234").unwrap();
        let display = change_display(&redactor, "edit a\n+sk-known-value-1234\n");
        assert!(!display.contains("sk-known-value-1234"));
        assert!(display.starts_with("edit a\n+"));
    }

    #[test]
    fn a_long_display_is_cut_at_a_line_and_counts_what_it_left_out() {
        let line = format!("+{}\n", "x".repeat(99));
        let raw = line.repeat(400);
        let display = change_display(&Redactor::new(), &raw);
        assert!(display.len() <= MAX_DISPLAY_BYTES);
        let (shown, note) = display.rsplit_once('\n').unwrap();
        let kept = shown.lines().count();
        assert!(shown.lines().all(|kept| format!("{kept}\n") == line));
        assert_eq!(note, format!("[… {} more lines not shown]", 400 - kept));
        assert_eq!(kept, (MAX_DISPLAY_BYTES - NOTE_RESERVE) / line.len());
    }

    #[test]
    fn a_first_line_over_the_bound_leaves_only_the_note() {
        let raw = format!("{}\nend\n", "y".repeat(MAX_DISPLAY_BYTES));
        assert_eq!(
            change_display(&Redactor::new(), &raw),
            "[… 2 more lines not shown]"
        );
    }
}
