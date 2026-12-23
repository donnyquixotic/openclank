//! The input line: a multi-line editor with the session's history. Enter
//! submits; Alt+Enter, Ctrl+J or a trailing backslash starts a new line,
//! since a terminal without the kitty keyboard protocol sends Shift+Enter as
//! Enter. Up and Down move between lines, and past the first or the last
//! one recall earlier submissions, and Ctrl+R searches them. A configured
//! key is drawn as the redaction marker, while the text keeps it as typed.

use std::mem;
use std::ops::Range;

use openclank_core::redact::{MARKER, Redactor};

use ratatui::buffer::CellWidth;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Position;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use crate::mark;
use crate::row::{self, HANG, Join};
use crate::screen::{self, Fitted};
use crate::theme::{self, Role};

/// The text being written, the cursor in it, and what was submitted before.
#[derive(Debug, Default)]
pub(crate) struct Input {
    text: String,
    /// A byte offset in `text`, on a character boundary.
    cursor: usize,
    /// Messages sent and drafts cleared, oldest first, without repeats in
    /// a row.
    history: Vec<String>,
    /// The history entry shown, and the draft it replaced.
    recall: Option<(usize, String)>,
    /// Ctrl+R's search while it's open; the text stays the draft until a
    /// match is taken.
    search: Option<Search>,
}

/// A search of the history for the entries that hold `query`.
#[derive(Debug, Default)]
struct Search {
    query: String,
    /// The entry matched; `None` when none holds the query.
    found: Option<usize>,
}

/// What the search line starts with.
const SEARCH: &str = "search: ";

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

impl Input {
    /// Whether nothing is written.
    #[must_use]
    pub(crate) const fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The text as typed, with the cursor at its end when `at_end`.
    pub(crate) fn text(&self) -> (&str, bool) {
        (&self.text, self.cursor == self.text.len())
    }

    /// Replaces the text, with the cursor at its end.
    pub(crate) fn replace(&mut self, text: String) {
        self.cursor = text.len();
        self.text = text;
    }

    /// Clears the text, keeping the history.
    fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.recall = None;
    }

    /// Clears the text into the history, so Up or Ctrl+R gives it back.
    pub(crate) fn clear_into_history(&mut self) {
        let text = mem::take(&mut self.text);
        self.clear();
        self.remember(text);
    }

    /// Takes `text` out of the history.
    pub(crate) fn forget(&mut self, text: &str) {
        self.history.retain(|entry| entry != text);
    }

    /// Adds `text` to the history as its newest entry, unless it's blank;
    /// an earlier entry of the same text leaves, so each is there once.
    pub(crate) fn remember(&mut self, text: String) {
        if !text.trim().is_empty() {
            self.history.retain(|entry| *entry != text);
            self.history.push(text);
        }
    }

    /// Whether Ctrl+R's search is open.
    pub(crate) const fn searching(&self) -> bool {
        self.search.is_some()
    }

    /// Puts `text` on the lines ahead of the draft, the cursor at its end.
    pub(crate) fn prepend(&mut self, text: &str) {
        let mut text = text.replace("\r\n", "\n").replace('\r', "\n");
        let end = text.len();
        if !self.text.is_empty() {
            text.push('\n');
        }
        self.text.insert_str(0, &text);
        self.cursor = end;
        self.recall = None;
    }

    /// Whether the cursor is on the input's first line.
    pub(crate) fn on_first_line(&self) -> bool {
        self.line_start() == 0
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
        if self.search.is_some() {
            self.search_key(key.code, ctrl || alt);
            return Edit::Edited;
        }
        match key.code {
            KeyCode::Char('r') if ctrl => {
                self.search = Some(Search {
                    query: String::new(),
                    found: self.history.len().checked_sub(1),
                });
            }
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
        self.remember(text.clone());
        Edit::Submitted(text)
    }

    /// What a key does while the search is open, `modified` with Ctrl or
    /// Alt: typing narrows it to the newest entry holding the query, Ctrl+R
    /// steps to an older one, Enter takes the match unsent, and Esc or
    /// Ctrl+C gives the draft back.
    fn search_key(&mut self, code: KeyCode, modified: bool) {
        let Some(search) = &mut self.search else {
            return;
        };
        let older = match code {
            KeyCode::Char('r') if modified => true,
            KeyCode::Char('c') if modified => {
                self.search = None;
                return;
            }
            KeyCode::Char(typed) if !modified => {
                search.query.push(typed);
                false
            }
            KeyCode::Backspace => {
                search.query.pop();
                false
            }
            KeyCode::Esc => {
                self.search = None;
                return;
            }
            KeyCode::Enter => {
                if let Some(found) = self.search.take().and_then(|search| search.found) {
                    self.show(self.history[found].clone());
                    self.recall = None;
                }
                return;
            }
            _ => return,
        };
        let below = match (older, search.found) {
            (true, Some(found)) => found,
            (true, None) => return,
            (false, _) => self.history.len(),
        };
        let query = &search.query;
        if let Some(found) = self.history[..below]
            .iter()
            .rposition(|entry| entry.contains(query.as_str()))
        {
            search.found = Some(found);
        } else if !older {
            search.found = None;
        }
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

    /// The input drawn at `width` columns, wrapped by word, and where
    /// the cursor sits among those lines, if anywhere. It is shown as typed,
    /// with what a terminal would act on stood in for and each key
    /// `redactor` holds replaced. What is submitted is the text as typed.
    /// Each line's first span is its prompt or hang, which its join doesn't
    /// count.
    #[must_use]
    pub(crate) fn layout(
        &self,
        width: u16,
        redactor: &Redactor,
    ) -> (Vec<Fitted>, Option<Position>) {
        if width == 0 {
            return (Vec::new(), None);
        }
        // A prompt leaves at least one cell, so every line advances.
        let prompt = screen::fitting_prefix(mark::selector(), width - 1);
        let hang = screen::fitting_prefix(HANG, width - 1);
        let Some(search) = &self.search else {
            let (shown, cursor) = displayed(&self.text, self.cursor, redactor);
            return Laid::out(&shown, cursor, width, prompt, hang).into_parts();
        };
        // The query, with the cursor at its end, above the match.
        let lead = screen::fitting_prefix(SEARCH, width - 1);
        let (query, end) = displayed(&search.query, search.query.len(), redactor);
        let (mut lines, cursor) = Laid::out(&query, end, width, lead, hang).into_parts();
        if let Some(found) = search.found {
            let (shown, _) = displayed(&self.history[found], 0, redactor);
            let (found, _) = Laid::out(&shown, usize::MAX, width, prompt, hang).into_parts();
            lines.extend(found);
        } else {
            let none = Line::styled("no match", theme::style(Role::Dim));
            lines.push((none, Join::New));
        }
        (lines, cursor)
    }
}

/// `text` as the input shows it, each key `redactor` holds replaced by the
/// marker and what a terminal would act on stood in for, with the byte
/// `cursor` as a count of the characters before it there; a cursor inside
/// a key sits after its marker.
fn displayed(text: &str, cursor: usize, redactor: &Redactor) -> (String, usize) {
    let mut shown = String::with_capacity(text.len());
    let mut position = None;
    let mut from = 0;
    let keys = redactor.keys_in(text);
    for key in keys.iter().map(Some).chain([None]) {
        let end = key.map_or(text.len(), |key| key.start);
        if position.is_none() && (from..=end).contains(&cursor) {
            position = Some(shown.chars().count() + text[from..cursor].chars().count());
        }
        shown.extend(text[from..end].chars().map(row::shown));
        if let Some(key) = key {
            shown.push_str(MARKER);
            if key.start < cursor && cursor < key.end {
                position = Some(shown.chars().count());
            }
            from = key.end;
        }
    }
    let position = position.unwrap_or_else(|| shown.chars().count());
    (shown, position)
}

/// The input laid out as drawn: one span per grapheme, so ratatui draws each
/// as it was measured; the graphemes that take no cell left out, as ratatui
/// leaves them out; and one too wide for any line drawn as U+FFFD. A line
/// breaks after its last space, as the conversation's do, or inside a word
/// longer than the line.
struct Laid {
    /// Each line's graphemes, after its prompt or hang.
    lines: Vec<Vec<String>>,
    /// The lines that follow a line feed, in order.
    breaks: Vec<usize>,
    prompt: &'static str,
    hang: &'static str,
    /// The cursor's line, and the cells before it on that line.
    cursor: Option<(usize, usize)>,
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
            breaks: Vec::new(),
            prompt,
            hang,
            cursor: None,
        };
        let mut used = 0;
        let mut at = 0;
        for (index, logical) in text.split('\n').enumerate() {
            if index > 0 {
                laid.breaks.push(laid.lines.len());
                laid.lines.push(Vec::new());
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
                    // A space past the edge carries no word down: the line
                    // ends where the word did.
                    used = if grapheme == " " {
                        laid.lines.push(Vec::new());
                        0
                    } else {
                        laid.wrap()
                    };
                }
                let count = grapheme.chars().count();
                if (at..at + count).contains(&cursor) {
                    laid.place(used);
                }
                if wide > 0 {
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

    const fn place(&mut self, used: usize) {
        self.cursor = Some((self.lines.len() - 1, used));
    }

    /// Starts a new line, carrying down the word the last one ends in, after
    /// a space past its first grapheme, with the cursor if it's there;
    /// returns the cells the new line holds.
    fn wrap(&mut self) -> usize {
        let row = self.lines.len() - 1;
        let line = &mut self.lines[row];
        let start = line
            .iter()
            .rposition(|grapheme| grapheme == " ")
            .filter(|&at| at > 0)
            .map_or(line.len(), |at| at + 1);
        let carried = line.split_off(start);
        let kept = cells(line);
        if let Some((at, used)) = &mut self.cursor
            && *at == row
            && *used >= kept
        {
            *at += 1;
            *used -= kept;
        }
        let used = cells(&carried);
        self.lines.push(carried);
        used
    }

    fn into_parts(self) -> (Vec<Fitted>, Option<Position>) {
        let style = row::PROMPT_STYLE;
        let (prompt, hang) = (self.prompt, self.hang);
        let cursor = self.cursor.map(|(at, used)| {
            let lead = if at == 0 { prompt } else { hang };
            Position::new(
                u16::try_from(usize::from(lead.cell_width()) + used).unwrap_or(u16::MAX),
                u16::try_from(at).unwrap_or(u16::MAX),
            )
        });
        let mut space = false;
        let lines = self
            .lines
            .into_iter()
            .enumerate()
            .map(|(row, graphemes)| {
                let lead = if row == 0 { prompt } else { hang };
                let join = if row == 0 || self.breaks.binary_search(&row).is_ok() {
                    Join::New
                } else {
                    Join::Wrapped { hang: 0, space }
                };
                space = graphemes.last().is_some_and(|last| last == " ");
                let mut spans = vec![Span::styled(lead, style)];
                spans.extend(graphemes.into_iter().map(Span::raw));
                (Line::from(spans), join)
            })
            .collect();
        (lines, cursor)
    }
}

/// The cells `graphemes` take.
fn cells(graphemes: &[String]) -> usize {
    graphemes
        .iter()
        .map(|grapheme| usize::from(grapheme.cell_width()))
        .sum()
}

#[cfg(test)]
mod tests;
