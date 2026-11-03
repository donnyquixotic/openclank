//! The terminal: raw mode, bracketed paste and an inline viewport under the
//! scrollback, and the loop that feeds the interface its events and keys.
//! Finished transcript lines are written above the viewport once and left to
//! the terminal's scrollback. The viewport grows when its contents need more
//! rows and shrinks only between turns, since each change of height asks the
//! terminal where its cursor is. Raw mode and paste are undone on every way
//! out, a panic included, and the panic hook installed for that stays: undoing
//! them again on a later panic does nothing.

use std::io::{self, Stdout, Write};
use std::panic;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use oclank_core::frontend::{Command, Event};
use ratatui::backend::{Backend, ClearType, CrosstermBackend};
use ratatui::crossterm::event::{
    self as terminal_event, DisableBracketedPaste, EnableBracketedPaste, Event as TerminalEvent,
    KeyEventKind,
};
use ratatui::crossterm::{cursor, execute, terminal};
use ratatui::layout::Position;
use ratatui::{Terminal, TerminalOptions, Viewport};

use crate::app::App;

/// How long the loop waits for a key before it looks for engine events.
const TICK: Duration = Duration::from_millis(20);

/// Runs the interface on the terminal until the engine stops sending
/// events, passing each command a key makes to `send`.
///
/// # Errors
///
/// Returns the failure to set up, draw on or read from the terminal; the
/// terminal is restored either way.
pub fn run(
    app: &mut App,
    events: &Receiver<Event>,
    send: &mut dyn FnMut(Command),
) -> io::Result<()> {
    terminal::enable_raw_mode()?;
    let _restore = Restore;
    execute!(io::stdout(), EnableBracketedPaste)?;
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));
    let mut screen = Screen::new(app)?;
    let result = drive(app, &mut screen, events, send);
    let leave = screen.leave();
    result.and(leave)
}

fn drive(
    app: &mut App,
    screen: &mut Screen,
    events: &Receiver<Event>,
    send: &mut dyn FnMut(Command),
) -> io::Result<()> {
    loop {
        let ended = loop {
            match events.try_recv() {
                Ok(event) => app.apply(&event),
                Err(TryRecvError::Empty) => break false,
                Err(TryRecvError::Disconnected) => break true,
            }
        };
        screen.draw(app)?;
        if ended {
            return Ok(());
        }
        if !terminal_event::poll(TICK)? {
            continue;
        }
        match terminal_event::read()? {
            TerminalEvent::Key(key) if key.kind != KeyEventKind::Release => {
                if let Some(command) = app.key(key) {
                    send(command);
                }
            }
            TerminalEvent::Paste(text) => app.paste(&text),
            _ => {}
        }
    }
}

/// The inline viewport and its height.
struct Screen {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    height: u16,
}

impl Screen {
    fn new(app: &App) -> io::Result<Self> {
        let (width, rows) = terminal::size()?;
        let height = fitted(app.height(width), rows);
        Ok(Self {
            terminal: inline(height)?,
            height,
        })
    }

    /// Writes the finished lines above the viewport, fits its height, and
    /// draws it.
    fn draw(&mut self, app: &mut App) -> io::Result<()> {
        let (width, rows) = terminal::size()?;
        let finished = app.take_finished(width);
        for chunk in finished.chunks(usize::from(u16::MAX)) {
            let count = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
            self.terminal.insert_before(count, |buffer| {
                for (y, line) in (0..count).zip(chunk) {
                    buffer.set_line(0, y, line, width);
                }
            })?;
        }
        let wanted = fitted(app.height(width), rows);
        if wanted > self.height || (wanted < self.height && !app.working()) {
            self.reopen(wanted)?;
        }
        self.terminal.draw(|frame| app.draw(frame))?;
        Ok(())
    }

    /// Clears the viewport and opens one of `height` rows where it began.
    fn reopen(&mut self, height: u16) -> io::Result<()> {
        self.clear()?;
        self.terminal = inline(height)?;
        self.height = height;
        Ok(())
    }

    /// Clears the viewport, leaving the cursor where it began, so what stays
    /// on the screen is the transcript.
    fn leave(&mut self) -> io::Result<()> {
        self.clear()?;
        self.terminal.show_cursor()
    }

    fn clear(&mut self) -> io::Result<()> {
        let top = self.terminal.get_frame().area().y;
        let backend = self.terminal.backend_mut();
        backend.set_cursor_position(Position::new(0, top))?;
        backend.clear_region(ClearType::AfterCursor)?;
        Backend::flush(backend)
    }
}

fn inline(height: u16) -> io::Result<Terminal<CrosstermBackend<Stdout>>> {
    Terminal::with_options(
        CrosstermBackend::new(io::stdout()),
        TerminalOptions {
            viewport: Viewport::Inline(height),
        },
    )
}

/// `wanted` rows, at least the fixed rows and at most the terminal's.
fn fitted(wanted: usize, rows: u16) -> u16 {
    u16::try_from(wanted)
        .unwrap_or(u16::MAX)
        .clamp(3, rows.max(3))
}

/// Undoes what [`run`] set up, when dropped.
struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        restore();
    }
}

/// Leaves raw mode and paste and shows the cursor, best effort: this runs on
/// the way out, where nothing is left to report a failure to.
fn restore() {
    let _ = terminal::disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(stdout, DisableBracketedPaste, cursor::Show);
    let _ = stdout.flush();
}
