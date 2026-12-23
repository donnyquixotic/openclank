//! A logical line of the transcript and how it wraps to the terminal's
//! width. Every piece of text enters a row through [`Row::push`], which
//! replaces what a terminal would act on instead of showing, so a reply
//! cannot move the cursor, change colors or reorder what is drawn, and what
//! ratatui would drop, so the text a row holds is the text drawn.

use std::borrow::Cow;
use std::mem;

use ratatui::buffer::CellWidth;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use crate::mark;
use crate::screen;
use crate::theme::{self, Role};

/// What starts every later line of the user's input.
pub(crate) const HANG: &str = "  ";

/// How the selector that starts the user's input is drawn: bold, in no
/// color.
pub(crate) const PROMPT_STYLE: Style = Style::new().add_modifier(Modifier::BOLD);

/// One line before wrapping: a lead such as a bullet or a quote bar, the
/// text, and the prefix that continues the lead on every wrapped line after
/// the first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Row {
    lead: Vec<Span<'static>>,
    hang: Vec<Span<'static>>,
    body: Vec<Span<'static>>,
    /// The width the row needs to be drawn at all; `None` for any.
    needs: Option<u16>,
    /// Where the row sits under the call above it; `None` at the edge.
    nest: Option<Nest>,
    /// What the row is painted in, to the window's edge, under its own
    /// styles; `None` for none.
    fill: Option<Style>,
    /// The span of `body` cut so that the row takes one line, and the
    /// fewest cells it's cut to; `None` for a row that wraps whole.
    label: Option<(usize, u16)>,
    /// Whether it's one line that touches another in the minimal view.
    touching: bool,
}

/// How a row sits under the call or heading above it: [`NEST`] cells in,
/// in a window at least [`NESTED_FROM`] columns wide, and at the edge in a
/// narrower one, such as a phone's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Nest {
    /// The first row of what a call returned, led by the corner that
    /// points back up at the call.
    First,
    /// Any other row under the call.
    Under,
}

/// What a nested row's text starts after, but for the first row of a result.
const NEST: &str = "    ";

/// The narrowest window whose rows nest under their calls.
const NESTED_FROM: u16 = 50;

/// What a wide tab becomes; no terminal tab stop survives wrapping.
const TAB: &str = "    ";

/// The fewest cells a label is cut to; with less room it's left out.
const LABEL_CELLS: u16 = 8;

impl Row {
    /// A row whose first wrapped line starts with `lead` and whose later
    /// ones start with `hang`.
    pub(crate) const fn new(lead: Vec<Span<'static>>, hang: Vec<Span<'static>>) -> Self {
        Self {
            lead,
            hang,
            body: Vec::new(),
            needs: None,
            nest: None,
            fill: None,
            label: None,
            touching: false,
        }
    }

    /// The row, as one line that touches another in the minimal view.
    pub(crate) fn touching(self) -> Self {
        Self {
            touching: true,
            ..self
        }
    }

    /// Whether the row touches another such line in the minimal view.
    pub(crate) const fn is_touching(&self) -> bool {
        self.touching
    }

    /// The row, painted in `fill` to the window's edge.
    pub(crate) fn filled(self, fill: Style) -> Self {
        Self {
            fill: Some(fill),
            ..self
        }
    }

    /// The row, sat under the call above it as `nest` says.
    pub(crate) fn nested(self, nest: Nest) -> Self {
        Self {
            nest: Some(nest),
            ..self
        }
    }

    /// The row, drawn only where `width` cells fit.
    pub(crate) fn needing(self, width: u16) -> Self {
        Self {
            needs: Some(width),
            ..self
        }
    }

    /// A row of unstyled text.
    pub(crate) fn plain(text: &str) -> Self {
        let mut row = Self::default();
        row.push(text, Style::new());
        row
    }

    /// Appends `text` in `style`, sanitized: tabs as spaces, and control,
    /// reordering and zero-width graphemes as U+FFFD.
    pub(crate) fn push(&mut self, text: &str, style: Style) {
        if !text.is_empty() {
            self.body
                .push(Span::styled(sanitize(text).into_owned(), style));
        }
    }

    /// Appends `text` as [`Row::push`] does, as the row's label: the one
    /// part cut, or left out, for the row to take one line.
    pub(crate) fn push_label(&mut self, text: &str, style: Style) {
        self.push_cut(text, style, LABEL_CELLS);
    }

    /// Appends `text` as [`Row::push`] does, left out where the row
    /// wouldn't take one line with it.
    pub(crate) fn push_if_it_fits(&mut self, text: &str, style: Style) {
        self.push_cut(text, style, screen::width(text));
    }

    /// Appends `text` as the row's label, cut to no fewer cells than
    /// `least`.
    fn push_cut(&mut self, text: &str, style: Style, least: u16) {
        if !text.is_empty() {
            self.label = Some((self.body.len(), least));
            self.push(text, style);
        }
    }

    /// The row with its label, the span `at`, cut to the room the rest
    /// leaves it in `width` columns, or left out with less than `least`.
    fn labelled(&self, at: usize, least: u16, width: u16) -> Self {
        let mut row = Self {
            label: None,
            ..self.clone()
        };
        let label = mem::take(&mut row.body[at].content);
        let rest = spans_width(&self.prefixes(width).0) + spans_width(&row.body);
        let room = width.saturating_sub(u16::try_from(rest).unwrap_or(u16::MAX));
        if room >= least || label.cell_width() <= room {
            row.body[at].content = screen::cut(&label, room).into();
        }
        row
    }

    /// The row wrapped to `width` columns: broken at the last space that
    /// fits, or inside a word longer than the line, never inside a
    /// grapheme, each measured as ratatui draws it so no line it is given is
    /// wider than the terminal.
    #[must_use]
    pub(crate) fn wrap(&self, width: u16) -> Vec<Line<'static>> {
        self.wrap_joined(width)
            .into_iter()
            .map(|(line, _)| line)
            .collect()
    }

    /// The row wrapped as [`Row::wrap`] wraps it, each line with how it
    /// joins the one before.
    #[must_use]
    pub(crate) fn wrap_joined(&self, width: u16) -> Vec<(Line<'static>, Join)> {
        if width == 0 || self.needs.is_some_and(|needs| width < needs) {
            return Vec::new();
        }
        if let Some((at, least)) = self.label {
            return self.labelled(at, least, width).wrap_joined(width);
        }
        let (lead, hang) = self.prefixes(width);
        // A prefix leaves at least one cell, so every row advances.
        let lead = cut(&lead, width - 1);
        let hang = cut(&hang, width - 1);
        let mut breaker = Breaker {
            first: usize::from(width) - spans_width(&lead),
            rest: usize::from(width) - spans_width(&hang),
            lines: Vec::new(),
            line: Vec::new(),
            used: 0,
            space: None,
            spaced: false,
        };
        let hang_width = u16::try_from(spans_width(&hang)).unwrap_or(u16::MAX);
        // Each grapheme keeps the index of its span, so that a wrapped line
        // joins only graphemes that were together, which ratatui measures
        // and draws as they were measured here.
        for (index, span) in self.body.iter().enumerate() {
            for grapheme in span.content.graphemes(true) {
                breaker.push(grapheme, index);
            }
        }
        breaker
            .finish()
            .into_iter()
            .enumerate()
            .map(|(index, (graphemes, spaced))| {
                let (mut spans, join) = if index == 0 {
                    (lead.clone(), Join::New)
                } else {
                    let join = Join::Wrapped {
                        hang: hang_width,
                        space: spaced,
                    };
                    (hang.clone(), join)
                };
                spans.extend(self.merge(graphemes));
                if let Some(fill) = self.fill {
                    for span in &mut spans {
                        span.style = fill.patch(span.style);
                    }
                    let room = usize::from(width).saturating_sub(spans_width(&spans));
                    spans.push(Span::styled(" ".repeat(room), fill));
                }
                (Line::from(spans), join)
            })
            .collect()
    }

    /// The lead and the hang at `width`, after the nest where the window
    /// is wide enough for it.
    fn prefixes(&self, width: u16) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
        let nest = self.nest.filter(|_| width >= NESTED_FROM);
        let first = match nest {
            None => Vec::new(),
            // A blank line under a call stays blank.
            Some(Nest::Under) if self.lead.is_empty() && self.body.is_empty() => Vec::new(),
            Some(Nest::Under) => vec![Span::raw(NEST)],
            Some(Nest::First) => vec![
                Span::raw("  "),
                Span::styled(mark::corner(), theme::style(Role::Dim)),
                Span::raw(" "),
            ],
        };
        let under = nest.map(|_| Span::raw(NEST));
        (
            first.into_iter().chain(self.lead.iter().cloned()).collect(),
            under.into_iter().chain(self.hang.iter().cloned()).collect(),
        )
    }

    /// Consecutive graphemes of one span of the body as one span.
    fn merge(&self, graphemes: Vec<(&str, usize)>) -> Vec<Span<'static>> {
        let mut spans: Vec<(String, usize)> = Vec::new();
        for (grapheme, span) in graphemes {
            match spans.last_mut() {
                Some((text, last)) if *last == span => text.push_str(grapheme),
                _ => spans.push((grapheme.to_owned(), span)),
            }
        }
        spans
            .into_iter()
            .map(|(text, span)| Span::styled(text, self.body[span].style))
            .collect()
    }
}

/// Breaks a row's graphemes into lines: at the last space that fits, or
/// before a grapheme for as long as it does not fit; a grapheme no line can
/// hold is drawn as one U+FFFD, and the record keeps what it was.
struct Breaker<'a> {
    first: usize,
    rest: usize,
    /// Each line, and whether the break before it took a space.
    lines: Vec<(Vec<(&'a str, usize)>, bool)>,
    line: Vec<(&'a str, usize)>,
    used: usize,
    /// The index in `line` of its last space, where it can break.
    space: Option<usize>,
    /// Whether the break before `line` took a space.
    spaced: bool,
}

/// How a wrapped line joins the one before it, so that a copy can give the
/// row's text back as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Join {
    /// It starts a row: a line of its own.
    New,
    /// It goes on with the row after its first `hang` cells of indent,
    /// with a space between it and the line before when `space` says the
    /// break took one.
    Wrapped { hang: u16, space: bool },
}

/// What a grapheme too wide for any line is drawn as.
pub(crate) const UNFITTABLE: &str = "\u{FFFD}";

impl<'a> Breaker<'a> {
    const fn room(&self) -> usize {
        if self.lines.is_empty() {
            self.first
        } else {
            self.rest
        }
    }

    fn push(&mut self, grapheme: &'a str, span: usize) {
        let wide = usize::from(grapheme.cell_width());
        if grapheme == " " && !self.line.is_empty() && self.used + wide > self.room() {
            self.lines.push((mem::take(&mut self.line), self.spaced));
            self.spaced = true;
            self.used = 0;
            self.space = None;
            return;
        }
        // The word carried down may not leave the grapheme room either.
        while !self.line.is_empty() && self.used + wide > self.room() {
            let (carried, spaced) = match self.space.take() {
                Some(at) => {
                    let carried = self.line.split_off(at + 1);
                    self.line.pop();
                    (carried, true)
                }
                None => (Vec::new(), false),
            };
            let broken = mem::replace(&mut self.line, carried);
            if !broken.is_empty() {
                self.lines.push((broken, self.spaced));
                self.spaced = spaced;
            }
            self.used = self
                .line
                .iter()
                .map(|(grapheme, _)| usize::from(grapheme.cell_width()))
                .sum();
        }
        let (grapheme, wide) = if wide > self.room() {
            (UNFITTABLE, 1)
        } else {
            (grapheme, wide)
        };
        if grapheme == " " {
            self.space = Some(self.line.len());
        }
        self.line.push((grapheme, span));
        self.used += wide;
    }

    fn finish(mut self) -> Vec<(Vec<(&'a str, usize)>, bool)> {
        self.lines.push((self.line, self.spaced));
        self.lines
    }
}

/// The start of `spans` that fits in `cells`, cut at a grapheme.
fn cut(spans: &[Span<'static>], cells: u16) -> Vec<Span<'static>> {
    let mut left = cells;
    let mut kept = Vec::new();
    for span in spans {
        let text = screen::fitting_prefix(&span.content, left);
        left -= text.cell_width();
        if !text.is_empty() {
            kept.push(Span::styled(text.to_owned(), span.style));
        }
        if text.len() < span.content.len() {
            break;
        }
    }
    kept
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// `text` as ratatui will draw it, grapheme for grapheme: tabs as spaces,
/// and every other grapheme it would not draw as it is replaced by U+FFFD.
/// A stand-in rather than a deletion, so that no two pieces of text are
/// joined that were apart.
pub(crate) fn sanitize(text: &str) -> Cow<'_, str> {
    if text.graphemes(true).all(is_drawn) {
        return Cow::Borrowed(text);
    }
    let mut shown = String::with_capacity(text.len());
    for grapheme in text.graphemes(true) {
        if grapheme == "\t" {
            shown.push_str(TAB);
        } else if is_drawn(grapheme) {
            shown.push_str(grapheme);
        } else {
            shown.push(char::REPLACEMENT_CHARACTER);
        }
    }
    Cow::Owned(shown)
}

/// Whether ratatui draws `grapheme` as it is: it holds no character a
/// terminal would act on, which ratatui would drop or the terminal obey,
/// and it takes a cell, since one that takes none is dropped too.
fn is_drawn(grapheme: &str) -> bool {
    !grapheme.chars().any(is_hidden) && grapheme.cell_width() > 0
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

/// `text` as a terminal shows it without acting on it: every character the
/// interface would not draw as it is, but a line feed or a tab, as U+FFFD,
/// for text written straight to a terminal.
#[must_use]
pub fn inert(text: &str) -> Cow<'_, str> {
    let acted_on = |c: char| is_hidden(c) && !matches!(c, '\n' | '\t');
    if !text.chars().any(acted_on) {
        return Cow::Borrowed(text);
    }
    text.chars()
        .map(|c| {
            if acted_on(c) {
                char::REPLACEMENT_CHARACTER
            } else {
                c
            }
        })
        .collect()
}

/// Control characters, and the formatting characters that reorder text on
/// screen without being seen.
#[must_use]
pub const fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
impl Row {
    /// The row as it reads on its first line: lead, then text.
    pub(crate) fn text(&self) -> String {
        self.lead
            .iter()
            .chain(&self.body)
            .map(|span| span.content.as_ref())
            .collect()
    }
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
    fn an_empty_label_leaves_the_row_wrapping_whole() {
        let mut row = Row::plain("one two");
        row.push_label("", Style::new());
        assert_eq!(texts(&row.wrap(4)), ["one", "two"]);
    }

    #[test]
    fn wraps_at_the_last_space_that_fits() {
        let row = Row::plain("the quick brown fox jumps");
        assert_eq!(texts(&row.wrap(10)), ["the quick", "brown fox", "jumps"]);
    }

    #[test]
    fn a_word_carried_down_still_breaks_before_what_does_not_fit() {
        let row = Row::plain(" abc\u{754C}");
        assert_eq!(texts(&row.wrap(4)), ["abc", "\u{754C}"]);
        let drawn = crate::testing::draw(&[row], 4);
        assert!(drawn.content.iter().any(|cell| cell.symbol() == "\u{754C}"));
        assert_eq!(
            texts(&Row::plain("ab cd\u{754C}\u{754C}").wrap(4)),
            ["ab", "cd\u{754C}", "\u{754C}"]
        );
    }

    #[test]
    fn no_wrapped_line_is_wider_than_the_terminal() {
        use ratatui::buffer::CellWidth;
        use unicode_segmentation::UnicodeSegmentation;
        let samples = [
            " abc\u{754C}",
            "a \u{754C}\u{754C} b\u{754C} \u{FF8A}\u{FF9E}x  y",
            "\u{754C} \u{754C}\u{754C}\u{754C} ab\u{754C}cd ef",
            "  lead  and   gaps \u{1F468}\u{200D}\u{1F469} end",
        ];
        for text in samples {
            for width in 0..=12 {
                let mut row = Row::new(vec![Span::raw("• ")], vec![Span::raw("  ")]);
                row.push(text, Style::new());
                for line in row.wrap(width) {
                    let shown = line.to_string();
                    let cells: usize = shown
                        .graphemes(true)
                        .map(|grapheme| usize::from(grapheme.cell_width()))
                        .sum();
                    assert!(
                        cells <= usize::from(width),
                        "{text:?} at {width}: {shown:?} takes {cells}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_nested_row_starts_four_cells_in_after_the_corner_and_wraps_under_its_text() {
        use super::Nest;
        let first = Row::plain("one two three four five six seven eight nine ten eleven")
            .nested(Nest::First);
        let under = Row::plain("twelve").nested(Nest::Under);
        let blank = Row::default().nested(Nest::Under);
        let lines = [first, under, blank]
            .iter()
            .flat_map(|row| row.wrap(52))
            .collect::<Vec<_>>();
        assert_eq!(
            texts(&lines),
            [
                "  └ one two three four five six seven eight nine ten",
                "    eleven",
                "    twelve",
                ""
            ]
        );
    }

    #[test]
    fn below_fifty_columns_a_nested_row_starts_at_the_edge() {
        use super::Nest;
        let row = Row::plain("one two").nested(Nest::First);
        assert_eq!(texts(&row.wrap(49)), ["one two"]);
        assert_eq!(texts(&row.wrap(50)), ["  └ one two"]);
    }

    #[test]
    fn in_the_plain_forms_a_nested_row_keeps_its_indent_without_the_corner() {
        crate::mark::use_plain_forms();
        let row = Row::plain("ok").nested(super::Nest::First);
        assert_eq!(texts(&row.wrap(80)), ["    ok"]);
    }

    #[test]
    fn a_filled_row_is_painted_to_the_edge_under_its_own_styles() {
        use ratatui::style::Color;
        let fill = Style::new().bg(Color::Blue).fg(Color::White);
        let mut row = Row::new(vec![Span::raw("> ")], vec![Span::raw("  ")]);
        row.push("hi there", Style::new().bold());
        let lines = row.filled(fill).wrap(7);
        assert_eq!(texts(&lines), ["> hi   ", "  there"]);
        for line in &lines {
            assert!(
                line.spans
                    .iter()
                    .all(|span| span.style.bg == Some(Color::Blue))
            );
        }
        assert_eq!(lines[0].spans[1].style, fill.bold());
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
    fn a_lead_wider_than_the_line_is_cut_to_leave_a_cell() {
        let mut row = Row::new(vec![Span::raw("1234. ")], vec![Span::raw("      ")]);
        row.push("ab", Style::new());
        assert_eq!(texts(&row.wrap(3)), ["12a", "  b"]);
    }

    #[test]
    fn stands_in_for_what_ratatui_would_drop() {
        let mut row = Row::plain("ab\u{200B}cd e\u{301}");
        row.push("\u{301}f", Style::new().bold());
        assert_eq!(row.text(), "ab\u{FFFD}cd e\u{301}\u{FFFD}f");
    }

    #[test]
    fn measures_graphemes_as_ratatui_draws_them() {
        // ratatui gives a halfwidth sound mark a cell of its own, which
        // Unicode does not: three cells for each of these, not two.
        let row = Row::plain("\u{FF8A}\u{FF9E}\u{FF8A}\u{FF9E}");
        assert_eq!(
            texts(&row.wrap(5)),
            ["\u{FF8A}\u{FF9E}", "\u{FF8A}\u{FF9E}"]
        );
    }

    #[test]
    fn a_row_split_across_spans_is_drawn_without_a_cut() {
        // Apart, ratatui gives these one cell and two; together, one
        // grapheme of three. Measured as drawn, nothing is cut at width 2.
        let mut row = Row::plain("\u{FF8A}");
        row.push("\u{FF9E}", Style::new());
        let drawn = crate::testing::draw(&[row], 2);
        let shown: String = drawn
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert_eq!(shown.replace(' ', ""), "\u{FF8A}\u{FF9E}");
    }

    #[test]
    fn inert_text_keeps_its_lines_and_tabs_and_nothing_a_terminal_acts_on() {
        assert_eq!(
            super::inert("a\u{1b}[2Jb\rc\u{202E}d\u{9b}e\tf\ng"),
            "a\u{FFFD}[2Jb\u{FFFD}c\u{FFFD}d\u{FFFD}e\tf\ng"
        );
        assert!(matches!(
            super::inert("plain\n"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn shows_what_a_terminal_would_act_on() {
        let row = Row::plain("a\u{1b}[2Jb\u{7}c\u{202E}d\u{9b}e\tf");
        assert_eq!(row.text(), "a\u{FFFD}[2Jb\u{FFFD}c\u{FFFD}d\u{FFFD}e    f");
    }
}
