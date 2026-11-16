//! The display of what an edit, a write or a command is about to do, as a
//! prompt shows it and the front-end receives it: redacted, bounded at a line
//! boundary with a final line saying how many lines were left out, and then
//! screened whole, so neither a replacement's edge nor the closing line can
//! leave a credential in it.

use std::borrow::Cow;

use crate::redact::{Redactor, presentable};

/// The longest display, in UTF-8 bytes, its closing line included.
pub(super) const MAX_DISPLAY_BYTES: usize = 16 * 1024;

/// Room kept for the closing line, which a line count of any size fits.
const NOTE_RESERVE: usize = 64;

/// `raw` redacted, cut when longer than [`MAX_DISPLAY_BYTES`], and withheld
/// whole when what is left still carries a credential.
pub(super) fn change_display(redactor: &Redactor, raw: &str) -> String {
    let redacted = redactor.redact(raw);
    presentable(redactor, &bounded(&redacted))
}

/// `text` whole when it fits, and otherwise its lines up to the last one
/// that leaves room for `[… N more lines not shown]`, then that line.
fn bounded(text: &str) -> Cow<'_, str> {
    if text.len() <= MAX_DISPLAY_BYTES {
        return Cow::Borrowed(text);
    }
    let budget = MAX_DISPLAY_BYTES - NOTE_RESERVE;
    let mut shown = 0;
    let mut kept = 0;
    for line in text.split_inclusive('\n') {
        if shown + line.len() > budget {
            break;
        }
        shown += line.len();
        kept += 1;
    }
    let omitted = text.split_inclusive('\n').count() - kept;
    Cow::Owned(format!(
        "{}[… {omitted} more lines not shown]",
        &text[..shown]
    ))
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
    fn a_credential_left_by_a_replacements_edge_withholds_the_display() {
        let mut redactor = Redactor::new();
        redactor.add_known_value("hunter2-hunter2").unwrap();
        redactor.add_known_spelling("ntial] tail").unwrap();
        let display = change_display(&redactor, "edit a\n+hunter2-hunter2 tail\n");
        assert_eq!(display, crate::redact::WITHHELD);
    }

    #[test]
    fn a_credential_spanning_the_cut_and_the_note_withholds_the_display() {
        let mut redactor = Redactor::new();
        redactor.add_known_spelling("zzzz\n[… 1 more").unwrap();
        let mut raw = format!("{}zzzz\n", "y".repeat(MAX_DISPLAY_BYTES - NOTE_RESERVE - 5));
        raw.push_str(&"x".repeat(NOTE_RESERVE + 10));
        let display = change_display(&redactor, &raw);
        assert_eq!(display, crate::redact::WITHHELD);
        let clean = change_display(&Redactor::new(), &raw);
        assert!(clean.ends_with("zzzz\n[… 1 more lines not shown]"));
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
