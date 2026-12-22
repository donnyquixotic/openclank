//! How a read presents a file's text: numbered lines of the requested range
//! within the result bound, and a note whenever more of the file remains.

use crate::redact::Redactor;

/// The most bytes of numbered lines one result holds.
pub(super) const MAX_RESULT_BYTES: usize = 100 * 1024;

/// The longest line shown, in characters; the rest of it is cut.
const MAX_LINE_CHARS: usize = 2000;

/// A file whose bytes are not UTF-8 text, which a read does not show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("The file is binary or not UTF-8 text, so it is not shown.")]
pub(crate) struct NotText;

/// Room kept within [`MAX_RESULT_BYTES`] for the note that more remains.
const NOTE_BYTES: usize = 128;

/// Lines `offset` to `offset + limit - 1` of `bytes`, numbered from 1,
/// within [`MAX_RESULT_BYTES`], the note that more remains included; each
/// line redacted by `redactor` before it is cut.
pub(crate) fn render(
    bytes: &[u8],
    offset: u32,
    limit: u32,
    redactor: &Redactor,
) -> Result<String, NotText> {
    if is_binary(bytes) {
        return Err(NotText);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| NotText)?;
    if text.is_empty() {
        return Ok("The file is empty.".to_owned());
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    let lines = || {
        body.split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
    };
    let total = lines().count();
    let first = usize::try_from(offset).unwrap_or(usize::MAX);
    if first > total {
        let lines = if total == 1 { "line" } else { "lines" };
        return Ok(format!(
            "The file has {total} {lines}; line {offset} is past its end."
        ));
    }
    let wanted = usize::try_from(limit).unwrap_or(usize::MAX);
    let mut shown = String::new();
    let mut last = first - 1;
    for (number, line) in (first..).zip(lines().skip(first - 1)).take(wanted) {
        let entry = numbered(number, &redactor.redact(line));
        if shown.len() + entry.len() > MAX_RESULT_BYTES - NOTE_BYTES && last >= first {
            break;
        }
        shown.push_str(&entry);
        last = number;
    }
    if last < total {
        let note = format!(
            "[Lines {first}-{last} of {total}; read from line {} for more.]\n",
            last + 1
        );
        shown.push_str(&note);
    }
    Ok(shown)
}

/// How much of a file is checked for a NUL byte, which marks it binary.
const BINARY_PROBE: usize = 8 * 1024;

/// Whether `bytes` hold a NUL in their first part, as binary files do.
pub(super) fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(BINARY_PROBE)].contains(&0)
}

/// One line as a result shows it: its number, a tab, and at most
/// [`MAX_LINE_CHARS`] characters.
fn numbered(number: usize, line: &str) -> String {
    match line.char_indices().nth(MAX_LINE_CHARS) {
        Some((cut, _)) => format!("{number:>6}\t{} [line cut]\n", &line[..cut]),
        None => format!("{number:>6}\t{line}\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_numbered_from_its_first_line() {
        let text = b"one\ntwo\r\nthree\n";
        assert_eq!(
            render(text, 1, 2000, &Redactor::new()).unwrap(),
            "     1\tone\n     2\ttwo\n     3\tthree\n"
        );
        assert_eq!(
            render(text, 2, 1, &Redactor::new()).unwrap(),
            "     2\ttwo\n[Lines 2-2 of 3; read from line 3 for more.]\n"
        );
        assert_eq!(
            render(b"no newline", 1, 5, &Redactor::new()).unwrap(),
            "     1\tno newline\n"
        );
        assert_eq!(
            render(text, 9, 1, &Redactor::new()).unwrap(),
            "The file has 3 lines; line 9 is past its end."
        );
        assert_eq!(
            render(b"no newline", 2, 1, &Redactor::new()).unwrap(),
            "The file has 1 line; line 2 is past its end."
        );
        assert_eq!(
            render(b"", 1, 5, &Redactor::new()).unwrap(),
            "The file is empty."
        );
        assert_eq!(render(b"\xff\xfe", 1, 5, &Redactor::new()), Err(NotText));
        assert_eq!(render(b"abc\0def\n", 1, 5, &Redactor::new()), Err(NotText));
    }

    #[test]
    fn results_and_lines_stay_within_their_bounds() {
        let long = "é".repeat(MAX_LINE_CHARS + 5);
        let shown = render(long.as_bytes(), 1, 1, &Redactor::new()).unwrap();
        assert_eq!(
            shown,
            format!("     1\t{} [line cut]\n", "é".repeat(MAX_LINE_CHARS))
        );

        let many = "x".repeat(99) + "\n";
        let file = many.repeat(2000);
        let shown = render(file.as_bytes(), 1, 2000, &Redactor::new()).unwrap();
        assert!(shown.len() <= MAX_RESULT_BYTES, "{}", shown.len());
        let (_, note) = shown.rsplit_once("[Lines 1-").unwrap();
        assert!(note.ends_with("for more.]\n"), "{note}");

        // A single line past the bound is still shown, cut to its limit.
        let wide = "y".repeat(MAX_LINE_CHARS * 30);
        assert!(
            render(wide.as_bytes(), 1, 1, &Redactor::new())
                .unwrap()
                .contains("[line cut]")
        );

        // A key across the cut is redacted before it.
        let mut redactor = Redactor::new();
        redactor.add_key("hunter2-hunter2").unwrap();
        let line = format!("{}hunter2-hunter2", "y".repeat(MAX_LINE_CHARS - 5));
        let shown = render(line.as_bytes(), 1, 1, &redactor).unwrap();
        assert!(!shown.contains("hunter"), "{shown}");
    }
}
