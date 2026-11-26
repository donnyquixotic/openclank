//! The backend the interface hands ratatui: the real one, with three things
//! ratatui does not offer. It gives ratatui the size the screen settled on
//! instead of reading the terminal, so ratatui never resizes the viewport
//! itself; its resize clears the whole screen when the width shrinks, and
//! the screen follows a resize its own way. It remembers where the cursor
//! was last placed, which ratatui keeps to itself. And it never reports a
//! failure to show the cursor to ratatui, whose terminal prints such a
//! failure itself when dropped; the failure is kept for the interface to
//! report itself. Without color, it draws every cell in the terminal's
//! own colors.

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell as BufferCell;
use ratatui::layout::{Position, Size};
use ratatui::style::Color;

/// A backend that reports a settled size, tracks the cursor and keeps
/// cursor failures to itself.
pub(super) struct Guarded<B: Backend> {
    inner: B,
    /// The size ratatui is given.
    size: Size,
    /// Where the last move or drawn cell left the cursor.
    cursor: Position,
    /// The first failure to show the cursor, for the interface to report.
    cursor_failure: Option<B::Error>,
}

impl<B: Backend> Guarded<B> {
    /// `inner`, reported to ratatui as `size`.
    pub(super) const fn new(inner: B, size: Size) -> Self {
        Self {
            inner,
            size,
            cursor: Position::ORIGIN,
            cursor_failure: None,
        }
    }

    /// The terminal's size now, which ratatui is not told.
    pub(super) fn measure(&self) -> Result<Size, B::Error> {
        self.inner.size()
    }

    /// Where the last move or drawn cell left the cursor.
    pub(super) const fn cursor(&self) -> Position {
        self.cursor
    }

    /// The backend in use, for a new viewport to be opened from.
    pub(super) const fn inner(&self) -> &B {
        &self.inner
    }

    /// The first failure to show the cursor since the last call.
    pub(super) const fn take_cursor_failure(&mut self) -> Option<B::Error> {
        self.cursor_failure.take()
    }

    /// The backend in use, for what ratatui's backend has no call for.
    pub(super) const fn inner_mut(&mut self) -> &mut B {
        &mut self.inner
    }
}

impl<B: Backend> Backend for Guarded<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), B::Error>
    where
        I: Iterator<Item = (u16, u16, &'a BufferCell)>,
    {
        let cursor = &mut self.cursor;
        let placed = |&(x, y, _): &(u16, u16, &BufferCell)| *cursor = Position::new(x, y);
        if crate::mark::colored() {
            return self.inner.draw(content.inspect(placed));
        }
        let uncolored: Vec<(u16, u16, BufferCell)> = content
            .map(|(x, y, cell)| {
                let mut cell = cell.clone();
                cell.set_fg(Color::Reset).set_bg(Color::Reset);
                (x, y, cell)
            })
            .collect();
        self.inner.draw(
            uncolored
                .iter()
                .map(|(x, y, cell)| (*x, *y, cell))
                .inspect(placed),
        )
    }

    fn append_lines(&mut self, n: u16) -> Result<(), B::Error> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> Result<(), B::Error> {
        self.inner.hide_cursor()
    }

    /// Never fails: a failure is kept, not returned.
    fn show_cursor(&mut self) -> Result<(), B::Error> {
        if let Some(Err(error)) = super::activity::run(|| self.inner.show_cursor()) {
            self.cursor_failure.get_or_insert(error);
        }
        Ok(())
    }

    fn get_cursor_position(&mut self) -> Result<Position, B::Error> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), B::Error> {
        let position = position.into();
        self.inner.set_cursor_position(position)?;
        self.cursor = position;
        Ok(())
    }

    fn clear(&mut self) -> Result<(), B::Error> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), B::Error> {
        self.inner.clear_region(clear_type)
    }

    /// The settled size, never a fresh read.
    fn size(&self) -> Result<Size, B::Error> {
        Ok(self.size)
    }

    fn window_size(&mut self) -> Result<WindowSize, B::Error> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> Result<(), B::Error> {
        self.inner.flush()
    }
}
