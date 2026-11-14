//! The backend the interface hands ratatui: the real one, with two things
//! ratatui does not offer. It remembers the last size ratatui read, which
//! ratatui then holds as the terminal's size, so the screen knows what
//! ratatui believes after a draw that resized it. And it never reports a
//! failure to show the cursor to ratatui, whose terminal prints such a
//! failure itself when dropped, unscreened; the failure is kept for the
//! interface to report through its own screened path.

use std::cell::Cell;

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell as BufferCell;
use ratatui::layout::{Position, Size};

/// A backend that remembers the sizes read through it and keeps cursor
/// failures to itself.
pub(super) struct Guarded<B: Backend> {
    inner: B,
    /// The last size any read returned.
    read: Cell<Size>,
    /// The first failure to show the cursor, for the interface to report.
    cursor_failure: Option<B::Error>,
}

impl<B: Backend> Guarded<B> {
    pub(super) const fn new(inner: B) -> Self {
        Self {
            inner,
            read: Cell::new(Size::ZERO),
            cursor_failure: None,
        }
    }

    /// The size the last read returned, which ratatui holds after a draw.
    pub(super) const fn last_read(&self) -> Size {
        self.read.get()
    }

    /// The first failure to show the cursor since the last call.
    pub(super) const fn take_cursor_failure(&mut self) -> Option<B::Error> {
        self.cursor_failure.take()
    }

    #[cfg(test)]
    pub(super) const fn inner(&self) -> &B {
        &self.inner
    }

    #[cfg(test)]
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
        self.inner.draw(content)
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
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> Result<(), B::Error> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), B::Error> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> Result<Size, B::Error> {
        let size = self.inner.size()?;
        self.read.set(size);
        Ok(size)
    }

    fn window_size(&mut self) -> Result<WindowSize, B::Error> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> Result<(), B::Error> {
        self.inner.flush()
    }
}
