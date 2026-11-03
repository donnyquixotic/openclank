use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;

use oclank_core::redact::Redactor;
use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
use ratatui::buffer::Cell as BufferCell;
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Size};
use ratatui::{Terminal, TerminalOptions, Viewport};

use super::Screen;
use crate::app::App;
use crate::testing::delta;

fn rows(buffer: &Buffer) -> Vec<String> {
    let width = usize::from(buffer.area.width);
    buffer
        .content
        .chunks(width)
        .map(|row| {
            row.iter()
                .map(Cell::symbol)
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

#[test]
fn a_line_finished_across_a_resize_is_written_whole_at_the_new_width() {
    let terminal = Terminal::with_options(
        TestBackend::new(40, 6),
        TerminalOptions {
            viewport: Viewport::Inline(3),
        },
    )
    .unwrap();
    let mut screen = Screen {
        terminal,
        height: 3,
        size: Size::ZERO,
    };
    let mut app = App::new(Arc::new(Redactor::new()));
    let line = "a line of sixty columns, which is wider than forty columns!";
    app.apply(&delta(1, &format!("{line}\n\nnext")));
    screen.terminal.backend_mut().resize(80, 6);
    screen.write_finished(&mut app).unwrap();
    let backend = screen.terminal.backend();
    let mut shown = rows(backend.scrollback());
    shown.extend(rows(backend.buffer()));
    assert!(shown.iter().any(|row| row == line), "{shown:#?}");
}

#[test]
fn finished_lines_wait_while_the_terminal_has_no_cell() {
    for (width, height) in [(0, 6), (40, 0)] {
        let terminal = Terminal::with_options(
            TestBackend::new(40, 6),
            TerminalOptions {
                viewport: Viewport::Inline(3),
            },
        )
        .unwrap();
        let mut screen = Screen {
            terminal,
            height: 3,
            size: Size::ZERO,
        };
        let mut app = App::new(Arc::new(Redactor::new()));
        app.apply(&delta(1, "kept for later\n\nnext"));
        screen.terminal.backend_mut().resize(width, height);
        screen.write_finished(&mut app).unwrap();
        screen.terminal.backend_mut().resize(40, 6);
        screen.write_finished(&mut app).unwrap();
        let backend = screen.terminal.backend();
        let mut shown = rows(backend.scrollback());
        shown.extend(rows(backend.buffer()));
        assert_eq!(
            shown.iter().filter(|row| *row == "kept for later").count(),
            1,
            "{shown:#?}"
        );
    }
}

/// A test terminal whose size changes between one read of it and the next,
/// as a real one can while a frame is drawn.
struct Scripted {
    inner: TestBackend,
    /// The sizes the next reads report; the last one stays.
    sizes: RefCell<VecDeque<Size>>,
}

impl Backend for Scripted {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a BufferCell)>,
    {
        self.inner.draw(content).map_err(|never| match never {})
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.inner.append_lines(n).map_err(|never| match never {})
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor().map_err(|never| match never {})
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor().map_err(|never| match never {})
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner
            .get_cursor_position()
            .map_err(|never| match never {})
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner
            .set_cursor_position(position)
            .map_err(|never| match never {})
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear().map_err(|never| match never {})
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.inner
            .clear_region(clear_type)
            .map_err(|never| match never {})
    }

    fn size(&self) -> io::Result<Size> {
        let mut sizes = self.sizes.borrow_mut();
        let size = if sizes.len() > 1 {
            sizes.pop_front()
        } else {
            sizes.front().copied()
        };
        Ok(size.unwrap_or(Size::ZERO))
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size().map_err(|never| match never {})
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush().map_err(|never| match never {})
    }
}

#[test]
fn a_resize_between_reads_neither_loses_nor_stalls_finished_lines() {
    // Each script is the sizes successive reads report: the first read finds a
    // cell or none, and the terminal changes before any later read.
    for script in [
        vec![Size::new(40, 6), Size::new(0, 6)],
        vec![Size::new(40, 6), Size::new(40, 0)],
        vec![Size::new(0, 6), Size::new(40, 6)],
        vec![Size::new(40, 0), Size::new(40, 6)],
    ] {
        let backend = Scripted {
            inner: TestBackend::new(40, 6),
            sizes: RefCell::new(VecDeque::from([Size::new(40, 6)])),
        };
        let terminal = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Inline(3),
            },
        )
        .unwrap();
        let mut screen = Screen {
            terminal,
            height: 3,
            size: Size::ZERO,
        };
        let mut app = App::new(Arc::new(Redactor::new()));
        app.apply(&delta(1, "kept\n\nnext"));
        *screen.terminal.backend().sizes.borrow_mut() = script.clone().into();
        screen.write_finished(&mut app).unwrap();
        *screen.terminal.backend().sizes.borrow_mut() = VecDeque::from([Size::new(40, 6)]);
        screen.write_finished(&mut app).unwrap();
        let inner = &screen.terminal.backend().inner;
        let mut shown = rows(inner.scrollback());
        shown.extend(rows(inner.buffer()));
        assert_eq!(
            shown.iter().filter(|row| *row == "kept").count(),
            1,
            "{script:?}: {shown:#?}"
        );
    }
}
