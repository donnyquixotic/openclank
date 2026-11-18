use std::sync::Arc;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;

use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
use ratatui::buffer::Cell as BufferCell;
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Size};

use super::{Screen, rows_above};
use crate::app::App;
use crate::testing::delta;

fn open<B: Backend + Clone>(backend: B, height: u16) -> Screen<B> {
    let size = backend.size().unwrap();
    Screen::open(backend, size, height, B::clone).unwrap()
}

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
    let mut screen = open(TestBackend::new(40, 6), 3);
    let mut app = App::new(Arc::default());
    let line = "a line of sixty columns, which is wider than forty columns!";
    app.apply(&delta(1, &format!("{line}\n\nnext")));
    screen.terminal.backend_mut().inner_mut().resize(80, 6);
    screen.draw(&mut app).unwrap();
    let backend = screen.terminal.backend().inner();
    let mut shown = rows(backend.scrollback());
    shown.extend(rows(backend.buffer()));
    assert!(shown.iter().any(|row| row == line), "{shown:#?}");
}

#[test]
fn finished_lines_wait_while_the_terminal_has_no_cell() {
    for (width, height) in [(0, 6), (40, 0)] {
        let mut screen = open(TestBackend::new(40, 6), 3);
        let mut app = App::new(Arc::default());
        app.apply(&delta(1, "kept for later\n\nnext"));
        screen
            .terminal
            .backend_mut()
            .inner_mut()
            .resize(width, height);
        screen.draw(&mut app).unwrap();
        screen.terminal.backend_mut().inner_mut().resize(40, 6);
        screen.draw(&mut app).unwrap();
        let backend = screen.terminal.backend().inner();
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
#[derive(Clone)]
struct Scripted {
    inner: TestBackend,
    /// The sizes the next reads report; the last one stays.
    sizes: RefCell<VecDeque<Size>>,
    /// Whether showing the cursor fails.
    cursor_fails: bool,
}

impl Scripted {
    fn new(width: u16, height: u16) -> Self {
        Self {
            inner: TestBackend::new(width, height),
            sizes: RefCell::new(VecDeque::from([Size::new(width, height)])),
            cursor_fails: false,
        }
    }

    fn report(screen: &Screen<Self>, sizes: &[Size]) {
        *screen.terminal.backend().inner().sizes.borrow_mut() = sizes.iter().copied().collect();
    }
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
        if self.cursor_fails {
            return Err(io::Error::other("Input/output"));
        }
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
        let mut screen = open(Scripted::new(40, 6), 3);
        let mut app = App::new(Arc::default());
        app.apply(&delta(1, "kept\n\nnext"));
        Scripted::report(&screen, &script);
        screen.draw(&mut app).unwrap();
        Scripted::report(&screen, &[Size::new(40, 6)]);
        screen.draw(&mut app).unwrap();
        let inner = &screen.terminal.backend().inner().inner;
        let mut shown = rows(inner.scrollback());
        shown.extend(rows(inner.buffer()));
        assert_eq!(
            shown.iter().filter(|row| *row == "kept").count(),
            1,
            "{script:?}: {shown:#?}"
        );
    }
}

#[test]
fn ratatui_draws_at_the_size_the_screen_read_even_if_the_terminal_changed_since() {
    let mut screen = open(Scripted::new(80, 6), 3);
    let mut app = App::new(Arc::default());
    Scripted::report(&screen, &[Size::new(80, 6), Size::new(40, 6)]);
    screen.draw(&mut app).unwrap();
    let inner = &screen.terminal.backend().inner().inner;
    let rule = rows(inner.buffer())
        .into_iter()
        .find(|row| row.starts_with('─'))
        .unwrap();
    assert_eq!(rule.chars().count(), 80);
}

#[test]
fn a_cursor_that_will_not_show_is_reported_by_the_screen_not_by_ratatui() {
    let mut backend = Scripted::new(40, 6);
    backend.cursor_fails = true;
    let mut screen = open(backend, 3);
    assert!(screen.terminal.show_cursor().is_ok());
    let failure = screen.leave().unwrap_err();
    assert_eq!(failure.to_string(), "Input/output");
}

/// Resizes the terminal under `screen` to `width` by `height` as GNOME
/// Terminal, tmux, kitty and VS Code do: each row becomes as many rows as
/// its text needs at the new width, the cursor moves with its text, and
/// rows pushed off the top join `history`, after the scrollback.
fn rewrap(screen: &mut Screen<TestBackend>, width: u16, height: u16, history: &mut Vec<String>) {
    let backend = screen.terminal.backend_mut().inner_mut();
    let cursor = backend.cursor_position();
    history.extend(rows(backend.scrollback()));
    let mut lines: Vec<String> = Vec::new();
    let mut at = Position::ORIGIN;
    for (y, row) in (0..).zip(rows(backend.buffer())) {
        if y == cursor.y {
            let y = u16::try_from(lines.len()).unwrap() + cursor.x / width;
            at = Position::new(cursor.x % width, y);
        }
        let chars: Vec<char> = row.chars().collect();
        if chars.is_empty() {
            lines.push(String::new());
        }
        lines.extend(chars.chunks(usize::from(width)).map(String::from_iter));
    }
    while lines.len() > usize::from(height) && lines.len() > usize::from(at.y) + 1 {
        if !lines.last().is_some_and(String::is_empty) {
            break;
        }
        lines.pop();
    }
    let overflow = lines.len().saturating_sub(usize::from(height));
    history.extend(lines.drain(..overflow));
    at.y -= u16::try_from(overflow).unwrap();
    lines.resize(usize::from(height), String::new());
    let width = usize::from(width);
    let mut next = TestBackend::with_lines(lines.iter().map(|line| format!("{line:width$}")));
    next.set_cursor_position(at).unwrap();
    *backend = next;
}

/// A screen of `width` by `height` that has shown eight paragraphs.
fn transcript(width: u16, height: u16) -> (Screen<TestBackend>, App) {
    let mut screen = open(TestBackend::new(width, height), 3);
    let mut app = App::new(Arc::default());
    let text: Vec<String> = (1..=8).map(|n| format!("paragraph {n}")).collect();
    app.apply(&delta(1, &format!("{}\n\nnext", text.join("\n\n"))));
    screen.draw(&mut app).unwrap();
    (screen, app)
}

/// Every row of `history`, the scrollback and the screen, oldest first,
/// without the blank rows at the bottom.
fn everything(screen: &Screen<TestBackend>, history: &[String]) -> Vec<String> {
    let backend = screen.terminal.backend().inner();
    let mut shown = history.to_vec();
    shown.extend(rows(backend.scrollback()));
    shown.extend(rows(backend.buffer()));
    while shown.last().is_some_and(String::is_empty) {
        shown.pop();
    }
    shown
}

/// Resizes a 40-column screen through `sizes` and checks that it ends as a
/// screen that started at the last size: the transcript whole, and nothing
/// left of an earlier viewport.
fn assert_resized_as_if_started_there(start: u16, sizes: &[(u16, u16)]) {
    let (mut screen, mut app) = transcript(40, start);
    let mut history = Vec::new();
    for &(width, height) in sizes {
        rewrap(&mut screen, width, height, &mut history);
        screen.draw(&mut app).unwrap();
    }
    let &(width, height) = sizes.last().unwrap();
    let (fresh, _) = transcript(width, height);
    assert_eq!(
        everything(&screen, &history),
        everything(&fresh, &[]),
        "{sizes:?}"
    );
}

#[test]
fn a_narrower_window_keeps_the_transcript_and_redraws_only_the_viewport() {
    assert_resized_as_if_started_there(24, &[(25, 24), (15, 24)]);
    assert_resized_as_if_started_there(12, &[(25, 12), (15, 12)]);
}

#[test]
fn a_wider_or_shorter_window_keeps_the_transcript_and_redraws_only_the_viewport() {
    assert_resized_as_if_started_there(24, &[(60, 24)]);
    assert_resized_as_if_started_there(24, &[(40, 14)]);
    assert_resized_as_if_started_there(24, &[(60, 14)]);
}

#[test]
fn rows_above_the_cursor_are_counted_as_the_terminal_rewraps_them() {
    assert_eq!(rows_above(&[40, 0, 12], Position::new(3, 3), 20), 4);
    assert_eq!(rows_above(&[40, 0, 12], Position::new(25, 2), 20), 4);
    assert_eq!(rows_above(&[40, 0, 12], Position::new(3, 3), 40), 3);
}
