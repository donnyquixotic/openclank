//! The input line: a multi-line editor with the session's history. Enter
//! submits; Alt+Enter, Ctrl+J or a trailing backslash starts a new line,
//! since a terminal without the kitty keyboard protocol sends Shift+Enter as
//! Enter. Up and Down move between lines, and past the first or the last
//! one recall earlier submissions. The input is the program's own output in
//! raw mode, so it is screened like every other line it draws.

use std::mem;
use std::ops::Range;

use oclank_core::redact::Redactor;
use ratatui::buffer::CellWidth;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Position;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use crate::{row, screen};

/// The text being written, the cursor in it, and what was submitted before.
#[derive(Debug, Default)]
pub(crate) struct Input {
    text: String,
    /// A byte offset in `text`, on a character boundary.
    cursor: usize,
    /// Submissions, oldest first, without repeats in a row.
    history: Vec<String>,
    /// The history entry shown, and the draft it replaced.
    recall: Option<(usize, String)>,
}

/// What a key did to the input.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Edit {
    /// The text changed, or the cursor moved, or nothing happened.
    Edited,
    /// Enter on text that is not blank: the text, now cleared.
    Submitted(String),
    /// The key means nothing to the input.
    Ignored,
}

const PROMPT: &str = "› ";
const HANG: &str = "  ";
/// What a character of a masked input is shown as.
const MASK: char = '•';

impl Input {
    /// Whether nothing is written.
    #[must_use]
    pub(crate) const fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Clears the text, keeping the history.
    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.recall = None;
    }

    /// Inserts pasted text at the cursor, its line endings as line feeds.
    pub(crate) fn paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.insert(&text);
    }

    /// Applies one key.
    pub(crate) fn key(&mut self, key: KeyEvent) -> Edit {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Enter if alt => self.insert("\n"),
            KeyCode::Char('j') if ctrl => self.insert("\n"),
            KeyCode::Enter => return self.enter(),
            KeyCode::Char('a') if ctrl => self.cursor = self.line_start(),
            KeyCode::Char('e') if ctrl => self.cursor = self.line_end(),
            KeyCode::Char('u') if ctrl => self.delete(self.line_start()..self.cursor),
            KeyCode::Char('k') if ctrl => self.delete(self.cursor..self.line_end()),
            KeyCode::Char('w') if ctrl => self.delete(self.word_start()..self.cursor),
            KeyCode::Char(_) if ctrl || alt => return Edit::Ignored,
            KeyCode::Char(c) => self.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace => self.delete(self.before()..self.cursor),
            KeyCode::Delete => self.delete(self.cursor..self.after()),
            KeyCode::Left => self.cursor = self.before(),
            KeyCode::Right => self.cursor = self.after(),
            KeyCode::Home => self.cursor = self.line_start(),
            KeyCode::End => self.cursor = self.line_end(),
            KeyCode::Up => self.up(),
            KeyCode::Down => self.down(),
            _ => return Edit::Ignored,
        }
        Edit::Edited
    }

    fn enter(&mut self) -> Edit {
        if self.cursor == self.text.len() && self.text.ends_with('\\') {
            self.text.pop();
            self.cursor -= 1;
            self.insert("\n");
            return Edit::Edited;
        }
        if self.text.trim().is_empty() {
            return Edit::Edited;
        }
        let text = mem::take(&mut self.text);
        self.clear();
        if self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        Edit::Submitted(text)
    }

    fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    fn delete(&mut self, range: Range<usize>) {
        self.cursor = range.start;
        self.text.replace_range(range, "");
    }

    fn before(&self) -> usize {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(at, _)| at)
    }

    fn after(&self) -> usize {
        self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |at| at + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |at| self.cursor + at)
    }

    /// The start of the word before the cursor, after the spaces before it.
    fn word_start(&self) -> usize {
        let start = self.line_start();
        let word = self.text[start..self.cursor].trim_end_matches(' ');
        word.rfind(' ').map_or(start, |at| start + at + 1)
    }

    /// The cursor's column within its line, in characters.
    fn column(&self) -> usize {
        self.text[self.line_start()..self.cursor].chars().count()
    }

    /// The offset at `column` characters into the line starting at `start`,
    /// or that line's end.
    fn at_column(&self, start: usize, column: usize) -> usize {
        let line = self.text[start..].split('\n').next().unwrap_or_default();
        line.char_indices()
            .nth(column)
            .map_or(start + line.len(), |(at, _)| start + at)
    }

    fn up(&mut self) {
        let start = self.line_start();
        if start == 0 {
            self.recall_older();
            return;
        }
        let previous = self.text[..start - 1].rfind('\n').map_or(0, |at| at + 1);
        self.cursor = self.at_column(previous, self.column());
    }

    fn down(&mut self) {
        let end = self.line_end();
        if end == self.text.len() {
            self.recall_newer();
            return;
        }
        self.cursor = self.at_column(end + 1, self.column());
    }

    fn recall_older(&mut self) {
        let index = match &self.recall {
            Some((0, _)) => return,
            Some((index, _)) => index - 1,
            None if self.history.is_empty() => return,
            None => self.history.len() - 1,
        };
        let draft = match self.recall.take() {
            Some((_, draft)) => draft,
            None => mem::take(&mut self.text),
        };
        self.show(self.history[index].clone());
        self.recall = Some((index, draft));
    }

    fn recall_newer(&mut self) {
        let Some((index, draft)) = self.recall.take() else {
            return;
        };
        if let Some(next) = self.history.get(index + 1) {
            self.show(next.clone());
            self.recall = Some((index + 1, draft));
        } else {
            self.show(draft);
        }
    }

    fn show(&mut self, text: String) {
        self.text = text;
        self.cursor = self.text.len();
    }

    /// The input drawn at `width` columns, wrapped by grapheme, and where
    /// the cursor sits among those lines, if anywhere. It is shown as typed,
    /// with what a terminal would act on stood in for, unless the screen of
    /// `redactor` would change it, read whole or as drawn: then every
    /// character but a line feed is shown as `•`. What is submitted is the
    /// text as typed.
    #[must_use]
    pub(crate) fn layout(
        &self,
        width: u16,
        redactor: &Redactor,
    ) -> (Vec<Line<'static>>, Option<Position>) {
        if width == 0 {
            return (Vec::new(), None);
        }
        // A prompt leaves at least one cell, so every line advances.
        let prompt = screen::fitting_prefix(PROMPT, width - 1);
        let hang = screen::fitting_prefix(HANG, width - 1);
        let cursor = self.text[..self.cursor].chars().count();
        let shown: String = self.text.chars().map(row::shown).collect();
        let visible = Laid::out(&shown, cursor, width, prompt, hang);
        if visible.passes(redactor) {
            return visible.into_parts();
        }
        let masked: String = shown
            .chars()
            .map(|c| if c == '\n' { c } else { MASK })
            .collect();
        let masked = Laid::out(&masked, cursor, width, prompt, hang);
        if masked.passes(redactor) {
            masked.into_parts()
        } else {
            (screen::withheld(width), None)
        }
    }
}

/// The input laid out as drawn: one span per grapheme, so ratatui draws each
/// as it was measured; the graphemes that take no cell left out, as ratatui
/// leaves them out; and one too wide for any line drawn as U+FFFD.
struct Laid {
    /// Each line's graphemes, after its prompt or hang.
    lines: Vec<Vec<String>>,
    /// The text as drawn with only its own line feeds, for the screen to
    /// read whole.
    whole: String,
    prompt: &'static str,
    hang: &'static str,
    cursor: Option<Position>,
}

impl Laid {
    /// `text` wrapped after `prompt` in `width` cells, with the cursor at the
    /// grapheme that holds its `cursor`th character.
    fn out(
        text: &str,
        cursor: usize,
        width: u16,
        prompt: &'static str,
        hang: &'static str,
    ) -> Self {
        let room = usize::from(width) - usize::from(prompt.cell_width());
        let mut laid = Self {
            lines: vec![Vec::new()],
            whole: String::new(),
            prompt,
            hang,
            cursor: None,
        };
        let mut used = 0;
        let mut at = 0;
        for (index, logical) in text.split('\n').enumerate() {
            if index > 0 {
                laid.lines.push(Vec::new());
                laid.whole.push('\n');
                used = 0;
                at += 1;
            }
            for grapheme in logical.graphemes(true) {
                let wide = usize::from(grapheme.cell_width());
                let (drawn, wide) = if wide > room {
                    (row::UNFITTABLE, 1)
                } else {
                    (grapheme, wide)
                };
                if wide > 0 && used + wide > room {
                    laid.lines.push(Vec::new());
                    used = 0;
                }
                let count = grapheme.chars().count();
                if (at..at + count).contains(&cursor) {
                    laid.place(used);
                }
                if wide > 0 {
                    // Read whole, the input is the graphemes ratatui draws,
                    // before any stand-in a width needs.
                    laid.whole.push_str(grapheme);
                    if let Some(line) = laid.lines.last_mut() {
                        line.push(drawn.to_owned());
                    }
                    used += wide;
                }
                at += count;
            }
            if at == cursor {
                // A cursor after a full line sits at the start of the next.
                if used >= room {
                    laid.lines.push(Vec::new());
                    used = 0;
                }
                laid.place(used);
            }
        }
        laid
    }

    fn place(&mut self, used: usize) {
        let row = self.lines.len() - 1;
        let lead = if row == 0 { self.prompt } else { self.hang };
        self.cursor = Some(Position::new(
            u16::try_from(usize::from(lead.cell_width()) + used).unwrap_or(u16::MAX),
            u16::try_from(row).unwrap_or(u16::MAX),
        ));
    }

    /// Whether the screen leaves the input unchanged, read whole with its
    /// prompts, and read as drawn.
    fn passes(&self, redactor: &Redactor) -> bool {
        let whole = format!(
            "{}{}",
            self.prompt,
            self.whole.replace('\n', &format!("\n{}", self.hang))
        );
        let drawn = self
            .lines
            .iter()
            .enumerate()
            .map(|(row, graphemes)| {
                let lead = if row == 0 { self.prompt } else { self.hang };
                format!("{lead}{}", graphemes.concat())
            })
            .collect::<Vec<_>>()
            .join("\n");
        redactor.screen(&whole) == whole && redactor.screen(&drawn) == drawn
    }

    fn into_parts(self) -> (Vec<Line<'static>>, Option<Position>) {
        let style = Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD);
        let (prompt, hang) = (self.prompt, self.hang);
        let lines = self
            .lines
            .into_iter()
            .enumerate()
            .map(|(row, graphemes)| {
                let lead = if row == 0 { prompt } else { hang };
                let mut spans = vec![Span::styled(lead, style)];
                spans.extend(graphemes.into_iter().map(Span::raw));
                Line::from(spans)
            })
            .collect();
        (lines, self.cursor)
    }
}

#[cfg(test)]
mod tests;
