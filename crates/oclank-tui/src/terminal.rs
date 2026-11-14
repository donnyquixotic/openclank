//! The terminal: raw mode, bracketed paste and an inline viewport under the
//! scrollback, and the loop that feeds the interface its events and keys.
//! Finished transcript lines are written above the viewport once and left to
//! the terminal's scrollback. The viewport grows when its contents need more
//! rows and shrinks only between turns, since each change of height asks the
//! terminal where its cursor is. Raw mode and paste are undone on every way
//! out; on a panic, by [`restore`], which the program's panic hook calls.

use std::io::{self, Stdout, Write};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use oclank_core::frontend::{Command, Event};
use ratatui::backend::{Backend, ClearType, CrosstermBackend};
use ratatui::crossterm::event::{
    self as terminal_event, DisableBracketedPaste, EnableBracketedPaste, Event as TerminalEvent,
    KeyEventKind,
};
use ratatui::crossterm::{cursor, execute, terminal};
use ratatui::layout::{Position, Rect, Size};
use ratatui::{Terminal, TerminalOptions, Viewport};

use crate::app::{AnswerContext, App};

mod activity;
mod guarded;

use guarded::Guarded;

/// How long the loop waits for a key before it looks for engine events.
const TICK: Duration = Duration::from_millis(20);

/// Lets interruption commands reach the engine even while input continues to arrive.
const BUFFERED_PER_TICK: usize = 64;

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
    let Some(started) = activity::run(|| {
        terminal::enable_raw_mode()?;
        let restore = Restore;
        execute!(io::stdout(), EnableBracketedPaste)?;
        Screen::new(app).map(|screen| (restore, screen))
    }) else {
        return Ok(());
    };
    let (_restore, mut screen) = started?;
    let result = drive(app, &mut screen, events, send);
    let leave = activity::run(|| screen.leave()).unwrap_or(Ok(()));
    result.and(leave)
}

fn drive(
    app: &mut App,
    screen: &mut Screen<CrosstermBackend<Stdout>>,
    events: &Receiver<Event>,
    send: &mut dyn FnMut(Command),
) -> io::Result<()> {
    // Drawing renders the live rows again, so an idle tick draws nothing.
    let mut changed = true;
    let mut displayed = None;
    loop {
        let Some(step) = activity::run(|| tick(app, screen, events, &mut changed, &mut displayed))
        else {
            return Ok(());
        };
        match step? {
            Step::Continue => {}
            // Sending may block on the engine, whose panic hook must acquire the gate.
            Step::Send(command) => send(command),
            Step::Buffered(commands) => {
                for command in commands {
                    send(command);
                }
            }
            Step::Finished => return Ok(()),
        }
        #[cfg(feature = "test-support")]
        {
            crate::test_support::displayed(app);
            crate::test_support::at(crate::test_support::Point::Tick);
        }
    }
}

enum Step {
    Continue,
    Send(Command),
    Buffered(Vec<Command>),
    Finished,
}

fn tick(
    app: &mut App,
    screen: &mut Screen<CrosstermBackend<Stdout>>,
    events: &Receiver<Event>,
    changed: &mut bool,
    displayed: &mut Option<AnswerContext>,
) -> io::Result<Step> {
    let ended = loop {
        match events.try_recv() {
            Ok(event) => {
                app.apply(&event);
                *changed = true;
            }
            Err(TryRecvError::Empty) => break false,
            Err(TryRecvError::Disconnected) => break true,
        }
    };
    if app.answer_context() != *displayed {
        app.block_answers(true);
    }
    let shown = if *changed || ended || app.answers_blocked() {
        *changed = false;
        let shown = screen.draw(app)?;
        if shown && !app.answers_blocked() {
            *displayed = app.answer_context();
        }
        shown
    } else {
        false
    };
    if ended {
        return Ok(Step::Finished);
    }
    if app.answers_blocked() {
        let (commands, pending) = drain_buffered(app, if shown { Duration::ZERO } else { TICK })?;
        if shown && !pending {
            app.block_answers(false);
            if screen.draw(app)? {
                *displayed = app.answer_context();
            } else {
                app.block_answers(true);
            }
        }
        return Ok(Step::Buffered(commands));
    }
    if terminal_event::poll(TICK)? {
        *changed = true;
        if let Some(command) = input(app, terminal_event::read()?) {
            return Ok(Step::Send(command));
        }
    }
    Ok(Step::Continue)
}

/// Drains a bounded batch while new choices are unavailable; denial and interruption still pass.
fn drain_buffered(app: &mut App, initial_wait: Duration) -> io::Result<(Vec<Command>, bool)> {
    let mut commands = Vec::new();
    for index in 0..BUFFERED_PER_TICK {
        if !terminal_event::poll(if index == 0 {
            initial_wait
        } else {
            Duration::ZERO
        })? {
            return Ok((commands, false));
        }
        if let Some(command) = input(app, terminal_event::read()?) {
            commands.push(command);
        }
    }
    Ok((commands, terminal_event::poll(Duration::ZERO)?))
}

/// Interprets the real terminal event under the current activation gate.
fn input(app: &mut App, event: TerminalEvent) -> Option<Command> {
    match event {
        TerminalEvent::Key(key) if key.kind != KeyEventKind::Release => {
            #[cfg(feature = "test-support")]
            if key.code == terminal_event::KeyCode::Enter {
                crate::test_support::at(crate::test_support::Point::Enter(app.shell_prompt_id()));
            }
            app.key(key)
        }
        TerminalEvent::Paste(text) => {
            app.paste(&text);
            None
        }
        _ => None,
    }
}

/// The inline viewport and its height.
struct Screen<B: Backend> {
    terminal: Terminal<Guarded<B>>,
    height: u16,
    /// The terminal's size as ratatui holds it: the size given to it, or
    /// the one it read itself on the last draw.
    size: Size,
}

impl<B: Backend> Screen<B> {
    /// A viewport of `height` rows under the cursor of `backend`.
    fn open(backend: B, height: u16) -> Result<Self, B::Error> {
        let terminal = Terminal::with_options(
            Guarded::new(backend),
            TerminalOptions {
                viewport: Viewport::Inline(height),
            },
        )?;
        let size = terminal.backend().last_read();
        Ok(Self {
            terminal,
            height,
            size,
        })
    }

    /// Writes the finished lines above the viewport and returns the height
    /// the viewport now wants, or `None` while the terminal has no cell,
    /// when finished lines wait for one and nothing is drawn. The size is
    /// read once and given to ratatui before anything is wrapped, so the
    /// lines are inserted at the size they were wrapped and checked at.
    fn write_finished(&mut self, app: &mut App) -> Result<Option<u16>, B::Error> {
        let size = self.terminal.size()?;
        if size.width == 0 || size.height == 0 {
            return Ok(None);
        }
        if size != self.size {
            self.terminal
                .resize(Rect::new(0, 0, size.width, size.height))?;
            self.size = size;
        }
        let finished = app.take_finished(size.width);
        for chunk in finished.chunks(usize::from(u16::MAX)) {
            let count = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
            self.terminal.insert_before(count, |buffer| {
                for (y, line) in (0..count).zip(chunk) {
                    buffer.set_line(0, y, line, size.width);
                }
            })?;
        }
        Ok(Some(fitted(app.height(size.width), size.height)))
    }

    /// Draws the viewport. ratatui reads the size again for it and resizes
    /// to what it read, which the screen then holds as ratatui's size.
    fn paint(&mut self, app: &App) -> Result<(), B::Error> {
        self.terminal.draw(|frame| app.draw(frame))?;
        self.size = self.terminal.backend().last_read();
        Ok(())
    }

    /// Clears the viewport, leaving the cursor where it began.
    fn clear(&mut self) -> Result<(), B::Error> {
        let top = self.terminal.get_frame().area().y;
        let backend = self.terminal.backend_mut();
        backend.set_cursor_position(Position::new(0, top))?;
        backend.clear_region(ClearType::AfterCursor)?;
        backend.flush()
    }

    /// Clears the viewport, so what stays on the screen is the transcript,
    /// and shows the cursor, returning a failure to show it, which ratatui
    /// never sees.
    fn leave(&mut self) -> Result<(), B::Error> {
        self.clear()?;
        self.terminal.show_cursor()?;
        match self.terminal.backend_mut().take_cursor_failure() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl Screen<CrosstermBackend<Stdout>> {
    fn new(app: &App) -> io::Result<Self> {
        let (width, rows) = terminal::size()?;
        Self::open(
            CrosstermBackend::new(io::stdout()),
            fitted(app.height(width), rows),
        )
    }

    /// Writes the finished lines above the viewport, fits its height, and
    /// draws it, unless the terminal has no cell.
    fn draw(&mut self, app: &mut App) -> io::Result<bool> {
        let Some(wanted) = self.write_finished(app)? else {
            return Ok(false);
        };
        if wanted > self.height || (wanted < self.height && !app.working()) {
            self.reopen(wanted)?;
        }
        #[cfg(feature = "test-support")]
        crate::test_support::at(crate::test_support::Point::BeforePaint(
            app.shell_prompt_id(),
        ));
        self.paint(app)?;
        Ok(true)
    }

    /// Clears the viewport and opens one of `height` rows where it began.
    /// The viewport replaced may fail to show its cursor as it goes; the
    /// new one sets the cursor again, so that failure is not reported.
    fn reopen(&mut self, height: u16) -> io::Result<()> {
        self.clear()?;
        *self = Self::open(CrosstermBackend::new(io::stdout()), height)?;
        Ok(())
    }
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
        activity::run(restore_terminal);
    }
}

/// Stops interface activity, leaves raw mode and paste, and shows the cursor.
/// Restoration is best effort because a panic has no further error-reporting path.
pub fn restore() {
    activity::stop(restore_terminal);
}

fn restore_terminal() {
    let _ = terminal::disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(stdout, DisableBracketedPaste, cursor::Show);
    let _ = stdout.flush();
}

#[cfg(test)]
mod tests;
