use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;

use oclank_core::redact::Redactor;
use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
use ratatui::buffer::Cell as BufferCell;
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Size};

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
    let mut screen = Screen::open(TestBackend::new(40, 6), 3).unwrap();
    let mut app = App::new(Arc::new(Redactor::new()));
    let line = "a line of sixty columns, which is wider than forty columns!";
    app.apply(&delta(1, &format!("{line}\n\nnext")));
    screen.terminal.backend_mut().inner_mut().resize(80, 6);
    screen.write_finished(&mut app).unwrap();
    let backend = screen.terminal.backend().inner();
    let mut shown = rows(backend.scrollback());
    shown.extend(rows(backend.buffer()));
    assert!(shown.iter().any(|row| row == line), "{shown:#?}");
}

#[test]
fn finished_lines_wait_while_the_terminal_has_no_cell() {
    for (width, height) in [(0, 6), (40, 0)] {
        let mut screen = Screen::open(TestBackend::new(40, 6), 3).unwrap();
        let mut app = App::new(Arc::new(Redactor::new()));
        app.apply(&delta(1, "kept for later\n\nnext"));
        screen
            .terminal
            .backend_mut()
            .inner_mut()
            .resize(width, height);
        screen.write_finished(&mut app).unwrap();
        screen.terminal.backend_mut().inner_mut().resize(40, 6);
        screen.write_finished(&mut app).unwrap();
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
        let mut screen = Screen::open(Scripted::new(40, 6), 3).unwrap();
        let mut app = App::new(Arc::new(Redactor::new()));
        app.apply(&delta(1, "kept\n\nnext"));
        Scripted::report(&screen, &script);
        screen.write_finished(&mut app).unwrap();
        Scripted::report(&screen, &[Size::new(40, 6)]);
        screen.write_finished(&mut app).unwrap();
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
fn a_size_ratatui_read_while_drawing_is_the_one_held_for_the_next_lines() {
    let mut screen = Screen::open(Scripted::new(80, 6), 3).unwrap();
    let mut app = App::new(Arc::new(Redactor::new()));
    screen.write_finished(&mut app).unwrap();
    Scripted::report(&screen, &[Size::new(40, 6)]);
    screen.paint(&app).unwrap();
    Scripted::report(&screen, &[Size::new(80, 6)]);
    let line = "a line of sixty columns, which is wider than forty columns!";
    app.apply(&delta(1, &format!("{line}\n\nnext")));
    screen.write_finished(&mut app).unwrap();
    let inner = &screen.terminal.backend().inner().inner;
    let mut shown = rows(inner.scrollback());
    shown.extend(rows(inner.buffer()));
    assert!(shown.iter().any(|row| row == line), "{shown:#?}");
}

#[test]
fn a_cursor_that_will_not_show_is_reported_by_the_screen_not_by_ratatui() {
    let mut backend = Scripted::new(40, 6);
    backend.cursor_fails = true;
    let mut screen = Screen::open(backend, 3).unwrap();
    assert!(screen.terminal.show_cursor().is_ok());
    let failure = screen.leave().unwrap_err();
    assert_eq!(failure.to_string(), "Input/output");
}

fn command_prompt() -> App {
    use oclank_core::record::{ApprovalRequested, ContentHash, Origin, RecordBody, Seq, ToolCall};
    let mut app = App::new(Arc::new(Redactor::new()));
    app.apply(&crate::testing::turn_started());
    app.apply(&crate::testing::record(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "shell".into(),
        tool: "shell".into(),
        args_display: String::new(),
        origin: Origin::User,
    })));
    let word = format!("{}sk-{}", "x".repeat(39), "a".repeat(20));
    app.apply(&crate::testing::record(RecordBody::ApprovalRequested(ApprovalRequested {
        op:Seq(5),intent_hash:ContentHash::of(b"intent"),display:format!("shell: \"native\" \"{word}\"\nruns: \"/native\"\nin: \"/work\"\nNot sandboxed: runs with your access to files and the network."),for_session:None,
    })));
    app
}

#[test]
fn resizing_before_the_actual_command_display_fit_uses_the_current_width() {
    use oclank_core::frontend::{Command, ShellAnswer, ShellPromptId};
    use oclank_core::record::Seq;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = command_prompt();
    let mut screen = Screen::open(Scripted::new(80, 6), 3).unwrap();
    assert!(app.height(80) > 0);
    Scripted::report(&screen, &[Size::new(40, 6)]);
    screen.write_finished(&mut app).unwrap();
    let inner = &screen.terminal.backend().inner().inner;
    let mut shown = rows(inner.scrollback());
    shown.extend(rows(inner.buffer()));
    assert!(shown.iter().any(|row| row == "[!]"), "{shown:?}");
    assert_eq!(
        app.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
        None
    );
    assert_eq!(
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        Some(Command::AnswerShell {
            id: ShellPromptId::initial(Seq(5)),
            answer: ShellAnswer::No
        })
    );
}

#[test]
fn a_command_waits_for_a_real_cell_before_its_first_display() {
    use oclank_core::frontend::{Command, ShellAnswer, ShellPromptId};
    use oclank_core::record::Seq;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    for size in [Size::new(0, 6), Size::new(80, 0)] {
        let mut app = command_prompt();
        let mut screen = Screen::open(Scripted::new(80, 6), 3).unwrap();
        Scripted::report(&screen, &[size]);
        assert_eq!(screen.write_finished(&mut app).unwrap(), None);
        assert_eq!(
            app.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
            None
        );
        Scripted::report(&screen, &[Size::new(80, 6)]);
        screen.write_finished(&mut app).unwrap();
        assert_eq!(
            app.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
            Some(Command::AnswerShell {
                id: ShellPromptId::initial(Seq(5)),
                answer: ShellAnswer::Yes
            })
        );
    }
}
