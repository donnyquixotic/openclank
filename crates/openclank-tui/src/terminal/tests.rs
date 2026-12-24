use std::cell::RefCell;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::io;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use openclank_core::frontend::Command;
use openclank_core::record::{ApprovalRequested, RecordBody, Seq, ToolCall};
use ratatui::backend::{Backend, ClearType, CrosstermBackend, TestBackend, WindowSize};
use ratatui::buffer::Cell as BufferCell;
use ratatui::buffer::{Buffer, Cell};
use ratatui::crossterm::event::{
    Event as TerminalEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::{Position, Size};

use super::{Copied, NoProgram, Screen, Surface, input, reach, rows_above};
use crate::app::App;
use crate::testing::{delta, record, turn_started};

/// The moment every draw happens unless a test says otherwise, so a
/// resize never settles by accident.
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// `ms` milliseconds after [`START`].
fn after(ms: u64) -> Instant {
    *START + Duration::from_millis(ms)
}

thread_local! {
    /// The main screen while a test terminal shows the alternate one.
    static MAIN: RefCell<Option<TestBackend>> = const { RefCell::new(None) };
    /// The system clipboard as a test terminal reaches it; `None` while
    /// no clipboard program is installed to read it.
    static CLIPBOARD: RefCell<Option<String>> = const { RefCell::new(Some(String::new())) };
}

/// An interface drawn in the inline viewport.
fn scrollback() -> App {
    App::new(Arc::default()).with_screen(crate::settings::Screen::Scrollback)
}

/// As a terminal does: an empty screen and scrollback, the cursor kept; the
/// alternate screen is a blank one, and leaving it brings the main one back
/// as it was, with the line after its cursor.
impl Surface for TestBackend {
    fn begin_update(&mut self) -> Result<(), Infallible> {
        Ok(())
    }

    fn end_update(&mut self) -> Result<(), Infallible> {
        Ok(())
    }

    fn purge(&mut self) -> Result<(), Infallible> {
        let cursor = self.cursor_position();
        let size = self.size()?;
        *self = Self::new(size.width, size.height);
        self.set_cursor_position(cursor)
    }

    fn enter_fullscreen(&mut self) -> Result<(), Infallible> {
        let size = self.size()?;
        let main = std::mem::replace(self, Self::new(size.width, size.height));
        MAIN.with(|saved| saved.replace(Some(main)));
        Ok(())
    }

    fn leave_fullscreen(&mut self, line: Option<&str>) -> Result<(), Infallible> {
        if let Some(main) = MAIN.with(RefCell::take) {
            *self = main;
        }
        if let Some(line) = line {
            let row = self.cursor_position().y;
            let cells: Vec<_> = line
                .chars()
                .map(|c| {
                    let mut cell = Cell::default();
                    cell.set_char(c);
                    cell
                })
                .collect();
            self.draw((0..).zip(&cells).map(|(x, cell)| (x, row, cell)))?;
        }
        Ok(())
    }

    fn copy(&mut self, text: &str) -> Result<Copied, Infallible> {
        CLIPBOARD.with(|clipboard| clipboard.replace(Some(text.to_owned())));
        Ok(Copied::Program("test-copy"))
    }

    fn paste(&mut self) -> Result<String, NoProgram> {
        CLIPBOARD
            .with(|clipboard| clipboard.borrow().clone())
            .ok_or(NoProgram::Missing(Some("wl-clipboard")))
    }
}

fn open<B: Surface + Clone>(backend: B, height: u16) -> Screen<B> {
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
    let mut app = scrollback();
    let line = "a line of sixty columns, which is wider than forty columns!";
    app.apply(&delta(1, &format!("{line}\n\nnext")));
    screen.terminal.backend_mut().inner_mut().resize(80, 6);
    screen.draw(&mut app, *START).unwrap();
    let backend = screen.terminal.backend().inner();
    let mut shown = rows(backend.scrollback());
    shown.extend(rows(backend.buffer()));
    assert!(shown.iter().any(|row| row == line), "{shown:#?}");
}

#[test]
fn finished_lines_wait_while_the_terminal_has_no_cell() {
    for (width, height) in [(0, 6), (40, 0)] {
        let mut screen = open(TestBackend::new(40, 6), 3);
        let mut app = scrollback();
        app.apply(&delta(1, "kept for later\n\nnext"));
        screen
            .terminal
            .backend_mut()
            .inner_mut()
            .resize(width, height);
        screen.draw(&mut app, *START).unwrap();
        screen.terminal.backend_mut().inner_mut().resize(40, 6);
        screen.draw(&mut app, *START).unwrap();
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
/// as a real one can while a frame is drawn, and which logs what it is sent.
#[derive(Clone)]
pub(super) struct Scripted {
    inner: TestBackend,
    /// The sizes the next reads report; the last one stays.
    sizes: RefCell<VecDeque<Size>>,
    /// Whether showing the cursor fails.
    cursor_fails: bool,
    /// What every backend opened from this one was sent, in order.
    log: Rc<RefCell<Vec<Sent>>>,
}

/// What a [`Scripted`] terminal was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sent {
    Begin,
    End,
    Purge,
    Fullscreen,
    Main,
    /// A request for where the cursor is, which the terminal answers as
    /// input.
    Query,
    /// Part of the screen cleared.
    Clear,
    /// Anything else that changes what the screen shows.
    Output,
}

impl Scripted {
    pub(super) fn new(width: u16, height: u16) -> Self {
        Self {
            inner: TestBackend::new(width, height),
            sizes: RefCell::new(VecDeque::from([Size::new(width, height)])),
            cursor_fails: false,
            log: Rc::default(),
        }
    }

    fn sent(&self, what: Sent) {
        self.log.borrow_mut().push(what);
    }

    fn purges(screen: &Screen<Self>) -> usize {
        let log = screen.terminal.backend().inner().log.borrow();
        log.iter().filter(|&&sent| sent == Sent::Purge).count()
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
        self.sent(Sent::Output);
        self.inner.draw(content).map_err(|never| match never {})
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.sent(Sent::Output);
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
        self.sent(Sent::Query);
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
        self.sent(Sent::Output);
        self.inner.clear().map_err(|never| match never {})
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.sent(Sent::Clear);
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

impl Surface for Scripted {
    fn begin_update(&mut self) -> io::Result<()> {
        self.sent(Sent::Begin);
        Ok(())
    }

    fn end_update(&mut self) -> io::Result<()> {
        self.sent(Sent::End);
        Ok(())
    }

    fn purge(&mut self) -> io::Result<()> {
        self.sent(Sent::Purge);
        self.inner.purge().map_err(|never| match never {})
    }

    fn enter_fullscreen(&mut self) -> io::Result<()> {
        self.sent(Sent::Fullscreen);
        self.inner
            .enter_fullscreen()
            .map_err(|never| match never {})
    }

    fn leave_fullscreen(&mut self, line: Option<&str>) -> io::Result<()> {
        self.sent(Sent::Main);
        self.inner
            .leave_fullscreen(line)
            .map_err(|never| match never {})
    }

    fn copy(&mut self, text: &str) -> io::Result<Copied> {
        self.inner.copy(text).map_err(|never| match never {})
    }

    fn paste(&mut self) -> Result<String, NoProgram> {
        self.inner.paste()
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
        let mut app = scrollback();
        app.apply(&delta(1, "kept\n\nnext"));
        Scripted::report(&screen, &script);
        screen.draw(&mut app, *START).unwrap();
        Scripted::report(&screen, &[Size::new(40, 6)]);
        screen.draw(&mut app, *START).unwrap();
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
    let mut app = scrollback();
    Scripted::report(&screen, &[Size::new(80, 6), Size::new(40, 6)]);
    screen.draw(&mut app, *START).unwrap();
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
    let failure = screen.leave(None).unwrap_err();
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
    let text: Vec<String> = (1..=8).map(|n| format!("paragraph {n}")).collect();
    session(width, height, &[&format!("{}\n\nnext", text.join("\n\n"))])
}

/// A screen of `width` by `height` that has drawn after each of `deltas`.
fn session(width: u16, height: u16, deltas: &[&str]) -> (Screen<TestBackend>, App) {
    let mut screen = open(TestBackend::new(width, height), 3);
    let mut app = scrollback();
    for text in deltas {
        app.apply(&delta(1, text));
        screen.draw(&mut app, *START).unwrap();
    }
    (screen, app)
}

/// Paragraphs that wrap at words, with a list and a quote whose indents
/// continue, ending in a reply still streaming.
const WRAPPING: [&str; 2] = [
    "The first paragraph has enough words to wrap a few times.\n\n\
     - a list item long enough to wrap onto a second row\n\n",
    "> a quoted line long enough to wrap onto another row\n\nand still stre",
];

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
        screen.draw(&mut app, *START).unwrap();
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
fn a_painted_rows_blank_cells_count_as_reached() {
    use ratatui::style::Color;
    let mut row = vec![Cell::new(" "); 30];
    row[0].set_symbol("❯");
    assert_eq!(reach(&row), 1);
    for cell in &mut row {
        cell.set_bg(Color::Rgb(0x36, 0x36, 0x36));
    }
    // A terminal keeps a painted blank as it keeps text, so a narrower one
    // gives the row as many rows as its paint needs.
    assert_eq!(reach(&row), 30);
    assert_eq!(rows_above(&[reach(&row)], Position::new(0, 1), 20), 2);
}

#[test]
fn rows_above_the_cursor_are_counted_as_the_terminal_rewraps_them() {
    assert_eq!(rows_above(&[40, 0, 12], Position::new(3, 3), 20), 4);
    assert_eq!(rows_above(&[40, 0, 12], Position::new(25, 2), 20), 4);
    assert_eq!(rows_above(&[40, 0, 12], Position::new(3, 3), 40), 3);
}

#[test]
fn the_transcript_is_written_again_at_a_new_width_once_the_width_settles() {
    for (width, height) in [(24, 24), (24, 8), (60, 24)] {
        let (mut screen, mut app) = session(40, height, &WRAPPING);
        let mut history = Vec::new();
        rewrap(&mut screen, width, height, &mut history);
        screen.draw(&mut app, *START).unwrap();
        screen.draw(&mut app, after(74)).unwrap();
        assert_ne!(screen.written, width, "rewritten before the width settled");
        screen.draw(&mut app, after(75)).unwrap();
        let (fresh, _) = session(width, height, &WRAPPING);
        assert_eq!(
            everything(&screen, &[]),
            everything(&fresh, &[]),
            "{width}x{height}"
        );
    }
}

#[test]
fn paragraphs_finished_while_the_width_settles_are_written_once_in_order() {
    let parts = [
        "one two three four five six\n\nseven eig",
        "ht nine\n\nten ele",
    ];
    let (mut screen, mut app) = session(40, 8, &parts[..1]);
    let mut history = Vec::new();
    rewrap(&mut screen, 16, 8, &mut history);
    screen.draw(&mut app, *START).unwrap();
    app.apply(&delta(1, parts[1]));
    screen.draw(&mut app, after(20)).unwrap();
    screen.draw(&mut app, after(100)).unwrap();
    let (fresh, _) = session(16, 8, &parts);
    assert_eq!(everything(&screen, &[]), everything(&fresh, &[]));
}

#[test]
fn a_drag_writes_the_transcript_once_at_its_last_width() {
    let mut screen = open(Scripted::new(40, 6), 3);
    let mut app = scrollback();
    app.apply(&delta(1, "kept\n\nnext"));
    screen.draw(&mut app, *START).unwrap();
    for (width, at) in [(30, 10), (20, 50)] {
        Scripted::report(&screen, &[Size::new(width, 6)]);
        screen.draw(&mut app, after(at)).unwrap();
    }
    assert!(!screen.settled(after(100)));
    screen.draw(&mut app, after(100)).unwrap();
    assert_eq!(Scripted::purges(&screen), 0);
    assert!(screen.settled(after(125)));
    screen.draw(&mut app, after(125)).unwrap();
    screen.draw(&mut app, after(300)).unwrap();
    assert_eq!(Scripted::purges(&screen), 1);
    assert_eq!(screen.written, 20);
    assert!(!screen.settled(after(300)));
}

#[test]
fn a_change_of_height_alone_or_back_to_the_written_width_clears_nothing() {
    for sizes in [
        vec![Size::new(40, 4), Size::new(40, 8)],
        vec![Size::new(30, 6), Size::new(40, 6)],
    ] {
        let mut screen = open(Scripted::new(40, 6), 3);
        let mut app = scrollback();
        app.apply(&delta(1, "kept\n\nnext"));
        screen.draw(&mut app, *START).unwrap();
        for (at, &size) in (10..).step_by(10).zip(&sizes) {
            Scripted::report(&screen, &[size]);
            screen.draw(&mut app, after(at)).unwrap();
        }
        screen.draw(&mut app, after(500)).unwrap();
        assert_eq!(Scripted::purges(&screen), 0, "{sizes:?}");
    }
}

#[test]
fn every_draw_is_one_synchronized_update() {
    let mut screen = open(Scripted::new(40, 6), 3);
    // Opening the viewport at the start isn't a draw.
    screen.terminal.backend().inner().log.borrow_mut().clear();
    let mut app = scrollback();
    app.apply(&delta(1, "kept\n\nnext"));
    screen.draw(&mut app, *START).unwrap();
    Scripted::report(&screen, &[Size::new(20, 6)]);
    screen.draw(&mut app, after(10)).unwrap();
    screen.draw(&mut app, after(100)).unwrap();
    let log = screen.terminal.backend().inner().log.borrow().clone();
    assert_eq!(log.iter().filter(|&&sent| sent == Sent::Purge).count(), 1);
    let mut open = false;
    for sent in &log {
        match sent {
            Sent::Begin => {
                assert!(!open, "{log:?}");
                open = true;
            }
            Sent::End => {
                assert!(open, "{log:?}");
                open = false;
            }
            Sent::Purge
            | Sent::Fullscreen
            | Sent::Main
            | Sent::Query
            | Sent::Clear
            | Sent::Output => {
                assert!(open, "{log:?}");
            }
        }
    }
    assert!(!open, "{log:?}");
}

#[test]
fn a_new_width_asks_where_the_cursor_is_before_it_clears() {
    let mut screen = open(Scripted::new(40, 6), 3);
    let mut app = scrollback();
    app.apply(&delta(1, "kept\n\nnext"));
    screen.draw(&mut app, *START).unwrap();
    screen.terminal.backend().inner().log.borrow_mut().clear();
    Scripted::report(&screen, &[Size::new(30, 6)]);
    screen.draw(&mut app, after(10)).unwrap();
    let log = screen.terminal.backend().inner().log.borrow().clone();
    let cleared = log.iter().position(|&sent| sent == Sent::Clear).unwrap();
    assert!(log[..cleared].contains(&Sent::Query), "{log:?}");
    assert!(!log[cleared..].contains(&Sent::Query), "{log:?}");
}

#[test]
fn an_approval_open_across_a_rewrite_is_shown_whole_and_still_answers() {
    let mut screen = open(TestBackend::new(40, 12), 3);
    let mut app = scrollback();
    app.apply(&turn_started());
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "c".to_owned(),
        tool: "command".to_owned(),
        args_display: String::new(),
    })));
    app.apply(&record(RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(5),
        display: "$ cargo test".to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    })));
    screen.draw(&mut app, *START).unwrap();
    let question = app.question();
    let mut history = Vec::new();
    rewrap(&mut screen, 30, 12, &mut history);
    screen.draw(&mut app, *START).unwrap();
    screen.draw(&mut app, after(100)).unwrap();
    assert_eq!(screen.written, 30);
    let shown = everything(&screen, &[]).join("\n");
    for line in ["$ cargo test", "Make this change?", "❯ Yes (y)", "No (n)"] {
        assert!(shown.contains(line), "{shown}");
    }
    assert_eq!(app.question(), question);
    let yes = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    assert!(matches!(
        app.key(yes),
        Some(Command::Answer {
            session: None,
            op: Seq(5),
            ..
        })
    ));
}

#[test]
fn the_terminal_is_sent_the_synchronized_update_and_purge_sequences() {
    let mut sent = Vec::new();
    let mut backend = CrosstermBackend::new(&mut sent);
    backend.begin_update().unwrap();
    backend.purge().unwrap();
    backend.end_update().unwrap();
    assert_eq!(
        String::from_utf8(sent).unwrap(),
        "\u{1b}[?2026h\u{1b}[2J\u{1b}[3J\u{1b}[?2026l"
    );
}

mod fullscreen;

/// A command's approval, asked at `now`.
fn ask_at(app: &mut App, now: Instant) {
    app.apply(&turn_started());
    app.apply(&record(RecordBody::ToolCall(ToolCall {
        op: Seq(5),
        call_id: "c".to_owned(),
        tool: "command".to_owned(),
        args_display: String::new(),
    })));
    let requested = RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(5),
        display: "$ cargo test".to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    });
    app.apply_at(&record(requested), now);
}

#[test]
fn only_keys_and_pastes_hold_an_approval_not_the_mouse_a_resize_or_focus() {
    let key = |kind| {
        TerminalEvent::Key(KeyEvent::new_with_kind(
            KeyCode::Char('a'),
            KeyModifiers::NONE,
            kind,
        ))
    };
    let mouse = |kind| {
        TerminalEvent::Mouse(MouseEvent {
            kind,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        })
    };
    for (event, holds) in [
        (key(KeyEventKind::Press), true),
        (key(KeyEventKind::Repeat), true),
        (TerminalEvent::Paste("text".to_owned()), true),
        (key(KeyEventKind::Release), false),
        (mouse(MouseEventKind::Moved), false),
        (mouse(MouseEventKind::ScrollUp), false),
        (mouse(MouseEventKind::Down(MouseButton::Left)), false),
        (TerminalEvent::Resize(40, 12), false),
        (TerminalEvent::FocusGained, false),
        (TerminalEvent::FocusLost, false),
    ] {
        let mut app = App::new(Arc::default());
        let backend = TestBackend::new(40, 12);
        let mut screen =
            Screen::start(&app, backend, Size::new(40, 12), 3, TestBackend::clone).unwrap();
        let before = Instant::now();
        input(&mut app, &mut screen, event.clone(), false);
        ask_at(&mut app, before);
        assert_eq!(app.question().is_none(), holds, "{event:?}");
    }
}

/// A screen of 40 by 12 with an approval open, whose heading is colored.
fn approving() -> (Screen<TestBackend>, App) {
    let mut screen = open(TestBackend::new(40, 12), 3);
    let mut app = scrollback();
    ask_at(&mut app, *START);
    screen.draw(&mut app, *START).unwrap();
    (screen, app)
}

/// Whether any cell of the screen is drawn in a color of its own.
fn colored(screen: &Screen<TestBackend>) -> bool {
    let buffer = screen.terminal.backend().inner().buffer();
    buffer.content().iter().any(|cell| {
        cell.fg != ratatui::style::Color::Reset || cell.bg != ratatui::style::Color::Reset
    })
}

#[test]
fn an_approval_says_it_needs_you_in_yellow() {
    let (screen, _app) = approving();
    assert!(
        everything(&screen, &[])
            .iter()
            .any(|row| row.starts_with("● needs you · "))
    );
    assert!(colored(&screen));
}

#[test]
fn without_color_every_cell_is_drawn_in_the_terminals_own_colors() {
    crate::mark::use_no_color();
    let (screen, _app) = approving();
    assert!(
        everything(&screen, &[])
            .iter()
            .any(|row| row.starts_with("● needs you · "))
    );
    assert!(!colored(&screen));
}

#[test]
fn without_color_a_failed_check_in_doctors_report_is_still_bold() {
    crate::mark::use_no_color();
    let report = ["ok    data  /data", "fail  model  none", "1 failed: model"];
    let mut app = scrollback().with_doctor(move || {
        let (sender, lines) = std::sync::mpsc::channel();
        sender.send(report.map(str::to_owned).to_vec()).unwrap();
        lines
    });
    app.paste("/doctor");
    assert_eq!(
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        None
    );
    assert!(app.refresh_doctor(*START));
    let mut screen = open(TestBackend::new(40, 12), 3);
    screen.draw(&mut app, *START).unwrap();
    assert!(!colored(&screen));
    let buffer = screen.terminal.backend().inner().buffer();
    let bold = |text: &str| {
        let shown = rows(buffer);
        let row = shown.iter().position(|row| row == text).unwrap();
        let cell = &buffer[(0, u16::try_from(row).unwrap())];
        cell.modifier.contains(ratatui::style::Modifier::BOLD)
    };
    assert_eq!(report.map(bold), [false, true, true]);
}
