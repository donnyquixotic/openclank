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
use unicode_width::UnicodeWidthChar;

use crate::row;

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

    /// The input drawn at `width` columns, wrapped by character, and where
    /// the cursor sits among those lines. The text is shown as
    /// [`Input::shown`] says.
    #[must_use]
    pub(crate) fn layout(&self, width: u16, redactor: &Redactor) -> (Vec<Line<'static>>, Position) {
        let width = usize::from(width);
        let room = width.saturating_sub(PROMPT.chars().count()).max(1);
        let shown = self.shown(redactor);
        // Shown and typed text have a character for each character, so the
        // cursor is found by its count.
        let at_cursor = self.text[..self.cursor].chars().count();
        let ends = shown.chars().count();
        let mut lines = Vec::new();
        let mut cursor = Position::default();
        let mut row = String::new();
        let mut used = 0;
        for (at, c) in shown.chars().enumerate().chain([(ends, '\n')]) {
            let wide = c.width().unwrap_or(0);
            // A cursor after a full line sits at the start of the next.
            let full = c == '\n' && at == at_cursor && used >= room;
            if full || (c != '\n' && used + wide > room) {
                lines.push(mem::take(&mut row));
                used = 0;
            }
            if at == at_cursor {
                cursor = Position::new(
                    u16::try_from(PROMPT.chars().count() + used).unwrap_or(u16::MAX),
                    u16::try_from(lines.len()).unwrap_or(u16::MAX),
                );
            }
            if c == '\n' {
                lines.push(mem::take(&mut row));
                used = 0;
            } else {
                row.push(c);
                used += wide;
            }
        }
        let prompt = Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD);
        let lines = lines
            .into_iter()
            .enumerate()
            .map(|(index, text)| {
                let lead = if index == 0 { PROMPT } else { HANG };
                Line::from(vec![Span::styled(lead, prompt), Span::raw(text)])
            })
            .collect();
        (lines, cursor)
    }

    /// The text as the input may show it, a character for each character
    /// typed: as typed, with what a terminal would act on stood in for; or,
    /// while the input as ratatui draws it, read with its prompt, holds
    /// anything the screen of `redactor` would change, all of it masked.
    /// What is submitted is the text as typed.
    fn shown(&self, redactor: &Redactor) -> String {
        let shown: String = self.text.chars().map(row::shown).collect();
        // ratatui draws no grapheme that takes no cell, which can join the
        // text around it, so the screen reads what will be drawn.
        let drawn: String = shown
            .graphemes(true)
            .filter(|grapheme| *grapheme == "\n" || grapheme.cell_width() > 0)
            .collect();
        let unit = format!("{PROMPT}{}", drawn.replace('\n', &format!("\n{HANG}")));
        if redactor.screen(&unit) == unit {
            shown
        } else {
            shown
                .chars()
                .map(|c| if c == '\n' { c } else { MASK })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests;
