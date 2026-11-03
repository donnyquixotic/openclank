//! A logical line of the transcript and how it wraps to the terminal's
//! width. Every piece of text enters a row through [`Row::push`], which
//! replaces what a terminal would act on instead of showing, so a reply
//! cannot move the cursor, change colors or reorder what is drawn.

use std::borrow::Cow;
use std::mem;

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

/// One line before wrapping: a lead such as a bullet or a quote bar, the
/// text, and the prefix that continues the lead on every wrapped line after
/// the first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Row {
    lead: Vec<Span<'static>>,
    hang: Vec<Span<'static>>,
    body: Vec<Span<'static>>,
}

/// What a wide tab becomes; no terminal tab stop survives wrapping.
const TAB: &str = "    ";

impl Row {
    /// A row whose first wrapped line starts with `lead` and whose later
    /// ones start with `hang`.
    pub(crate) const fn new(lead: Vec<Span<'static>>, hang: Vec<Span<'static>>) -> Self {
        Self {
            lead,
            hang,
            body: Vec::new(),
        }
    }

    /// A row of unstyled text.
    pub(crate) fn plain(text: &str) -> Self {
        let mut row = Self::default();
        row.push(text, Style::new());
        row
    }

    /// Appends `text` in `style`, with control and bidirectional formatting
    /// characters shown as U+FFFD and tabs as spaces.
    pub(crate) fn push(&mut self, text: &str, style: Style) {
        if !text.is_empty() {
            self.body
                .push(Span::styled(sanitize(text).into_owned(), style));
        }
    }

    /// The row as it reads on its first line: lead, then text.
    pub(crate) fn text(&self) -> String {
        self.lead
            .iter()
            .chain(&self.body)
            .map(|span| span.content.as_ref())
            .collect()
    }

    /// The row wrapped to `width` columns: broken at the last space that
    /// fits, or inside a word longer than the line, never inside a
    /// character.
    #[must_use]
    pub(crate) fn wrap(&self, width: u16) -> Vec<Line<'static>> {
        let first = usize::from(width).saturating_sub(spans_width(&self.lead));
        let rest = usize::from(width).saturating_sub(spans_width(&self.hang));
        let chars: Vec<(char, Style)> = self
            .body
            .iter()
            .flat_map(|span| span.content.chars().map(move |c| (c, span.style)))
            .collect();
        let mut lines = Vec::new();
        let mut line: Vec<(char, Style)> = Vec::new();
        let mut used = 0;
        // The index in `line` of its last space, where it can break.
        let mut space = None;
        for (c, style) in chars {
            let wide = c.width().unwrap_or(0);
            let room = if lines.is_empty() { first } else { rest }.max(1);
            if used + wide > room && !line.is_empty() {
                if c == ' ' {
                    // The space that does not fit is the break itself.
                    lines.push(mem::take(&mut line));
                    used = 0;
                    space = None;
                    continue;
                }
                let carried = match space.take() {
                    Some(at) => {
                        let carried = line.split_off(at + 1);
                        line.pop();
                        carried
                    }
                    None => Vec::new(),
                };
                lines.push(line);
                used = carried.iter().map(|(c, _)| c.width().unwrap_or(0)).sum();
                line = carried;
            }
            if c == ' ' {
                space = Some(line.len());
            }
            line.push((c, style));
            used += wide;
        }
        lines.push(line);
        lines
            .into_iter()
            .enumerate()
            .map(|(index, chars)| {
                let prefix = if index == 0 { &self.lead } else { &self.hang };
                let mut spans = prefix.clone();
                spans.extend(merge(chars));
                Line::from(spans)
            })
            .collect()
    }
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// Consecutive characters of one style as one span.
fn merge(chars: Vec<(char, Style)>) -> Vec<Span<'static>> {
    let mut spans: Vec<(String, Style)> = Vec::new();
    for (c, style) in chars {
        match spans.last_mut() {
            Some((text, last)) if *last == style => text.push(c),
            _ => spans.push((c.to_string(), style)),
        }
    }
    spans
        .into_iter()
        .map(|(text, style)| Span::styled(text, style))
        .collect()
}

/// `text` with every character a terminal would act on replaced by one it
/// shows: a stand-in rather than a deletion, so no two pieces of text are
/// joined that were apart.
fn sanitize(text: &str) -> Cow<'_, str> {
    if !text.chars().any(|c| c == '\t' || is_hidden(c)) {
        return Cow::Borrowed(text);
    }
    let mut shown = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\t' => shown.push_str(TAB),
            c if is_hidden(c) => shown.push(char::REPLACEMENT_CHARACTER),
            c => shown.push(c),
        }
    }
    Cow::Owned(shown)
}

/// How the input line shows `c`: one character for one, so the cursor
/// stays where it was typed; a line feed is kept for the caller to break on.
pub(crate) const fn shown(c: char) -> char {
    match c {
        '\n' => '\n',
        '\t' => ' ',
        c if is_hidden(c) => char::REPLACEMENT_CHARACTER,
        c => c,
    }
}

/// Control characters, and the formatting characters that reorder text on
/// screen without being seen.
const fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use ratatui::style::Style;
    use ratatui::text::{Line, Span};

    use super::Row;

    fn texts(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn wraps_at_the_last_space_that_fits() {
        let row = Row::plain("the quick brown fox jumps");
        assert_eq!(texts(&row.wrap(10)), ["the quick", "brown fox", "jumps"]);
    }

    #[test]
    fn breaks_a_word_longer_than_the_line() {
        let row = Row::plain("abcdefghij kl");
        assert_eq!(texts(&row.wrap(4)), ["abcd", "efgh", "ij", "kl"]);
    }

    #[test]
    fn continues_the_lead_with_the_hang() {
        let mut row = Row::new(vec![Span::raw("• ")], vec![Span::raw("  ")]);
        row.push("one two three", Style::new());
        assert_eq!(texts(&row.wrap(9)), ["• one two", "  three"]);
    }

    #[test]
    fn counts_wide_characters_twice_and_never_splits_one() {
        let row = Row::plain("日本語の文");
        assert_eq!(texts(&row.wrap(5)), ["日本", "語の", "文"]);
    }

    #[test]
    fn keeps_styles_across_a_break() {
        let mut row = Row::default();
        row.push("plain ", Style::new());
        row.push("bold words", Style::new().bold());
        let lines = row.wrap(11);
        assert_eq!(texts(&lines), ["plain bold", "words"]);
        assert_eq!(lines[1].spans, [Span::styled("words", Style::new().bold())]);
    }

    #[test]
    fn an_empty_row_is_one_line_of_its_lead() {
        let row = Row::new(vec![Span::raw("│")], Vec::new());
        assert_eq!(texts(&row.wrap(20)), ["│"]);
    }

    #[test]
    fn a_line_narrower_than_the_lead_still_advances() {
        let mut row = Row::new(vec![Span::raw("1234. ")], vec![Span::raw("      ")]);
        row.push("ab", Style::new());
        assert_eq!(texts(&row.wrap(3)), ["1234. a", "      b"]);
    }

    #[test]
    fn shows_what_a_terminal_would_act_on() {
        let row = Row::plain("a\u{1b}[2Jb\u{7}c\u{202E}d\u{9b}e\tf");
        assert_eq!(row.text(), "a\u{FFFD}[2Jb\u{FFFD}c\u{FFFD}d\u{FFFD}e    f");
    }
}
