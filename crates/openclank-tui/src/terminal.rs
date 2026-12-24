//! The terminal: raw mode, bracketed paste and an inline viewport under the
//! scrollback, and the loop that feeds the interface its events and keys.
//! Finished transcript lines are written above the viewport once and left to
//! the terminal's scrollback. The viewport grows when its contents need more
//! rows and shrinks only between turns, since each change of height asks the
//! terminal where its cursor is. While the width changes, the scrollback is
//! left to the terminal and only the viewport is redrawn; once it has stayed
//! the same for [`QUIET`], the screen and scrollback are cleared and the
//! transcript is written again at the new width. Every draw is one
//! synchronized update, so it shows whole. With the screen set to
//! fullscreen, the default, the interface draws on the terminal's alternate
//! screen instead, scrolls the conversation itself and copies what a drag
//! selects, and a resize redraws the next frame at the new size. The tab
//! title follows the session's state, and the bell rings after the
//! terminal reports losing focus. A connected phone gets its own fullscreen
//! view, drawn beside the terminal's at the phone's size. Raw mode, paste, focus reports, the title
//! and the fullscreen view are undone on every way out; on a panic, by
//! [`restore`], which the program's panic hook calls. Only the fullscreen
//! view stays up from one session to the next. On Unix, Ctrl+Z undoes them
//! too, suspends to the shell, and sets them up again on `fg`.

use std::io::{self, Stdout, Write};
use std::mem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use openclank_core::frontend::{Command, Event};
use ratatui::backend::{Backend, ClearType, CrosstermBackend};
use ratatui::buffer::{Buffer, Cell};
use ratatui::crossterm::event::{
    self as terminal_event, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture,
    EnableBracketedPaste, EnableFocusChange, EnableMouseCapture, Event as TerminalEvent, KeyCode,
    KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::crossterm::style::Print;
use ratatui::crossterm::{cursor, execute, queue, terminal};
use ratatui::layout::{Position, Size};
use ratatui::style::Color;
use ratatui::text::Line;
use ratatui::{Terminal, TerminalOptions, Viewport};

use crate::app::{App, Next, Question};
use crate::settings;

mod activity;
mod background;
mod clipboard;
mod fullscreen;
mod guarded;
mod phone;
mod questions;
mod trust;

pub use clipboard::status as clipboard_status;
use clipboard::{Copied, NoProgram};
use fullscreen::{Conversation, NOTICE, Used, WARNING};
use guarded::Guarded;
pub use questions::Questions;
pub use trust::ask_trust;

/// How long the loop waits for a key before it looks for engine events.
const TICK: Duration = Duration::from_millis(20);

/// Lets interruption commands reach the engine even while input continues to arrive.
const BUFFERED_PER_TICK: usize = 64;

/// How long the width stays the same before the transcript is written again
/// at it, so a drag writes it once.
const QUIET: Duration = Duration::from_millis(75);

/// Written on the main screen when a session in the fullscreen view ends.
const CONTINUE: &str = "Continue this conversation with openclank --continue.";

/// Written in place of [`CONTINUE`], in either view, once the screen is left,
/// when another terminal took the session over.
const MOVED: &str = "This session moved to another terminal.";

/// How often the loop looks for another terminal's claim on the session.
const CLAIM_CHECK: Duration = Duration::from_secs(1);

/// Whether the real terminal shows the fullscreen view, for [`restore`].
static FULLSCREEN: AtomicBool = AtomicBool::new(false);

/// Runs the interface on the terminal until the engine stops sending
/// events, passing each command a key makes to `send`. It draws on the
/// fullscreen view the session before it left up, `kept`, and returns its
/// own when `app` opens another session, but for `/setup`, which asks on
/// the main screen.
///
/// # Errors
///
/// Returns the failure to set up, draw on or read from the terminal; the
/// terminal is restored either way.
pub fn run(
    app: &mut App,
    kept: Option<Restore>,
    events: &Receiver<Event>,
    send: &mut dyn FnMut(Command),
) -> io::Result<Option<Restore>> {
    // Dropped before the setup below, which it would undo.
    let kept = kept.filter(|_| app.screen() == settings::Screen::Fullscreen);
    let Some(started) = activity::run(|| {
        terminal::enable_raw_mode()?;
        let restore = kept.unwrap_or_else(|| Restore(()));
        if crate::theme::asks_background() {
            crate::theme::set_background(background::background());
        }
        execute!(io::stdout(), EnableBracketedPaste, EnableFocusChange)?;
        Screen::new(app).map(|screen| (restore, screen))
    }) else {
        return Ok(None);
    };
    let (restore, mut screen) = started?;
    let mut drawn = Drawn {
        // Drawing renders the live rows again, so an idle tick draws
        // nothing.
        changed: true,
        question: None,
        step: None,
        title: String::new(),
        phone: None,
        claim_checked: Instant::now(),
        taken_over: false,
    };
    let result = drive(app, &mut screen, &mut drawn, events, send);
    // A session that opens another, as /clear and /resume do, leaves the
    // line to the last one; one you sent nothing in, which `--continue`
    // passes over, has none.
    let line = (!drawn.taken_over && app.next().is_none() && app.sent()).then_some(CONTINUE);
    let keep = !drawn.taken_over
        && screen.conversation.is_some()
        && app.next().is_some_and(|next| *next != Next::Setup);
    let left = activity::run(|| {
        if keep {
            screen.hold(app)?;
            return Ok(Some(restore));
        }
        screen.leave(line)?;
        if drawn.taken_over {
            write!(io::stdout(), "{MOVED}\r\n")?;
        }
        Ok(None)
    })
    .unwrap_or(Ok(None));
    result.and(left)
}

fn drive(
    app: &mut App,
    screen: &mut Screen<CrosstermBackend<Stdout>>,
    drawn: &mut Drawn,
    events: &Receiver<Event>,
    send: &mut dyn FnMut(Command),
) -> io::Result<()> {
    loop {
        let Some(step) = activity::run(|| tick(app, screen, events, drawn)) else {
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
        for command in app.take_settled() {
            send(command);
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

/// What the loop has drawn and written, so it does again only what
/// changed.
struct Drawn {
    /// Whether the interface changed since it was last drawn.
    changed: bool,
    /// The question last drawn whole.
    question: Option<Question>,
    /// The working mark's step last drawn, as [`crate::mark::working_step`]
    /// counts them.
    step: Option<u64>,
    /// The tab title last written.
    title: String,
    /// The connected phone's screen.
    phone: Option<phone::Attached>,
    /// When the loop last looked for a claim on the session.
    claim_checked: Instant,
    /// Whether another terminal took the session over, which a quit ends.
    taken_over: bool,
}

/// Takes in what the phone remote and `/doctor`'s report have for the
/// screen since the last tick, and opens an approval your typing held once
/// you've stopped; whether any of them changed the screen.
fn refreshed(app: &mut App, now: Instant) -> bool {
    let remote = app.refresh_remote();
    let doctor = app.refresh_doctor(now);
    let opened = app.open_held(now);
    remote || doctor || opened
}

/// Blocks answers while the question open isn't the one `displayed`. An
/// offer to accept a plan that [`App::take_offer_closed`] gives was, so the
/// rest of the burst that closed it is typed too.
pub(crate) fn block_unseen(app: &mut App, displayed: &mut Option<Question>) {
    if app
        .take_offer_closed()
        .is_some_and(|closed| *displayed == Some(closed))
    {
        *displayed = None;
    }
    if app.question() != *displayed {
        app.block_answers(true);
    }
}

fn tick(
    app: &mut App,
    screen: &mut Screen<CrosstermBackend<Stdout>>,
    events: &Receiver<Event>,
    drawn: &mut Drawn,
) -> io::Result<Step> {
    let Drawn {
        changed,
        question: displayed,
        step,
        title,
        phone,
        claim_checked,
        taken_over,
    } = drawn;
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
    let now = Instant::now();
    if !*taken_over && now.duration_since(*claim_checked) >= CLAIM_CHECK {
        *claim_checked = now;
        if app.claimed() {
            *taken_over = true;
            return Ok(Step::Send(Command::Quit));
        }
    }
    if refreshed(app, now) {
        *changed = true;
    }
    signal(app, title)?;
    block_unseen(app, displayed);
    // A running turn's mark moves each 100 ms where it fades, and its mark
    // and time once a second elsewhere; nothing running, nothing redraws.
    let running = app.running_time(now).map(crate::mark::working_step);
    if running != *step {
        *step = running;
        *changed = true;
    }
    // A search on the phone can show long output whole here too.
    let redraw = *changed
        || ended
        || app.answers_blocked()
        || screen.settled(now)
        || screen.notice_ended(now)
        || screen.expanded != app.expanded();
    let shown = if redraw {
        *changed = false;
        let shown = screen.draw(app, now)?;
        if shown && !app.answers_blocked() {
            *displayed = app.question();
        }
        shown
    } else {
        false
    };
    phone::draw(app, phone, redraw)?;
    // Once the session is handed over, what is typed is dropped.
    if *taken_over {
        if !ended && terminal_event::poll(TICK)? {
            terminal_event::read()?;
        }
        return Ok(if ended {
            Step::Finished
        } else {
            Step::Continue
        });
    }
    if let Some(commands) = phone::input(app, phone) {
        *changed = true;
        if !commands.is_empty() {
            return Ok(Step::Buffered(commands));
        }
    }
    if ended {
        return Ok(Step::Finished);
    }
    if app.answers_blocked() {
        let wait = if shown { Duration::ZERO } else { TICK };
        let (commands, pending) = drain_buffered(app, screen, wait)?;
        if shown && !pending {
            unblock(app, screen, phone, displayed)?;
        }
        return Ok(Step::Buffered(commands));
    }
    if terminal_event::poll(TICK)? {
        *changed = true;
        let event = terminal_event::read()?;
        #[cfg(unix)]
        if is_suspend(&event) {
            suspend(app, screen)?;
            // The shell may have set its own title meanwhile.
            title.clear();
            return Ok(Step::Continue);
        }
        let blocked = app.answers_blocked();
        if let Some(command) = input(app, screen, event, blocked) {
            return Ok(Step::Send(command));
        }
    }
    Ok(Step::Continue)
}

/// Lets answers through again, nothing typed before the question being
/// left, and draws the question whole: on the desk, which blocks them
/// again if it can't draw, and on the phone.
fn unblock<B: Surface<Error = io::Error>>(
    app: &mut App,
    screen: &mut Screen<B>,
    phone: &mut Option<phone::Attached>,
    displayed: &mut Option<Question>,
) -> io::Result<()> {
    app.block_answers(false);
    if screen.draw(app, Instant::now())? {
        *displayed = app.question();
    } else {
        app.block_answers(true);
    }
    phone::draw(app, phone, true)
}

/// Whether `event` is Ctrl+Z, which raw mode delivers as a key.
#[cfg(unix)]
fn is_suspend(event: &TerminalEvent) -> bool {
    matches!(
        event,
        TerminalEvent::Key(key)
            if key.kind != KeyEventKind::Release
                && key.code == KeyCode::Char('z')
                && key.modifiers == KeyModifiers::CONTROL
    )
}

/// Suspends to the shell as Ctrl+Z does outside raw mode: leaves the
/// screen as quitting does, with a line on how to come back in place of
/// the one on how to continue, and stops the process group. Once `fg`
/// brings it back to the foreground, it sets the terminal up again and
/// draws the screen anew. A session leader, which isn't stopped, says
/// nothing.
#[cfg(unix)]
fn suspend(app: &App, screen: &mut Screen<CrosstermBackend<Stdout>>) -> io::Result<()> {
    screen.leave(None)?;
    restore_terminal(None);
    // Run by the terminal itself, with no shell to return to, it isn't
    // stopped, so it has nothing to say.
    if rustix::process::getsid(None)? != rustix::process::getpid() {
        writeln!(io::stdout(), "OpenClank is suspended; `fg` brings it back.")?;
    }
    rustix::process::kill_current_process_group(rustix::process::Signal::TSTP)?;
    // Continued in the background, by `bg` or by a shell that hung up,
    // setting the terminal up would stop the process again on SIGTTOU, for
    // good once that shell is gone. It waits for `fg` instead; a hang-up
    // ends the process meanwhile.
    while rustix::termios::tcgetpgrp(io::stdin())? != rustix::process::getpgrp() {
        std::thread::sleep(TICK);
    }
    terminal::enable_raw_mode()?;
    execute!(io::stdout(), EnableBracketedPaste, EnableFocusChange)?;
    *screen = Screen::new(app)?;
    Ok(())
}

/// Writes the tab title when it changed from `title`, and rings the bell
/// when it is due.
fn signal(app: &mut App, title: &mut String) -> io::Result<()> {
    let now = app.title();
    if now != *title {
        execute!(io::stdout(), terminal::SetTitle(&now))?;
        *title = now;
    }
    if app.take_bell() {
        execute!(io::stdout(), Print('\x07'))?;
    }
    Ok(())
}

/// Drains a bounded batch while new choices are unavailable; denial and interruption still pass.
fn drain_buffered<B: Surface>(
    app: &mut App,
    screen: &mut Screen<B>,
    initial_wait: Duration,
) -> io::Result<(Vec<Command>, bool)> {
    let mut commands = Vec::new();
    for index in 0..BUFFERED_PER_TICK {
        if !terminal_event::poll(if index == 0 {
            initial_wait
        } else {
            Duration::ZERO
        })? {
            return Ok((commands, false));
        }
        let blocked = app.answers_blocked();
        if let Some(command) = input(app, screen, terminal_event::read()?, blocked) {
            commands.push(command);
        }
    }
    Ok((commands, terminal_event::poll(Duration::ZERO)?))
}

/// `event` with Ctrl and Alt taken off a character that came with both and
/// is no ASCII letter or digit: Windows reports `AltGr`, which types it, as
/// both, while a Ctrl+Alt shortcut names a letter or digit.
fn altgr_typed(mut event: TerminalEvent) -> TerminalEvent {
    let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    if let TerminalEvent::Key(key) = &mut event
        && let KeyCode::Char(typed) = key.code
        && key.modifiers.contains(altgr)
        && !typed.is_ascii_alphanumeric()
    {
        key.modifiers.remove(altgr);
    }
    event
}

/// Interprets a terminal event on `screen` under the current activation
/// gate, its keys kept from answering when `blocked`: in the fullscreen
/// view, the view takes its keys and the mouse first, and sending a
/// message follows it again.
fn input<B: Surface>(
    app: &mut App,
    screen: &mut Screen<B>,
    event: TerminalEvent,
    blocked: bool,
) -> Option<Command> {
    let event = altgr_typed(event);
    if let TerminalEvent::Key(key) = event
        && key.kind != KeyEventKind::Release
        && key.code == KeyCode::Char('f')
        && key.modifiers.contains(KeyModifiers::CONTROL)
    {
        screen.find(app, String::new());
        return None;
    }
    if let TerminalEvent::Mouse(mouse) = event
        && mouse.kind == MouseEventKind::Down(MouseButton::Left)
    {
        screen.keep_around(mouse.row);
    }
    let in_thread = screen.thread.is_some();
    // A thread open takes the view's keys, and Esc goes back from it.
    let (view, reply, overlay) = match (screen.thread.as_mut(), screen.conversation.as_mut()) {
        (Some((_, thread)), _) => (Some(thread), Vec::new(), true),
        (None, Some(view)) => {
            let reply = app.reply(view.width());
            (Some(view), reply, app.overlay_open())
        }
        (None, None) => (None, Vec::new(), false),
    };
    if let Some(view) = view {
        let used = match event {
            TerminalEvent::Key(key) if key.kind != KeyEventKind::Release => {
                let draft = screen.draft.unselect(key, &[]);
                match screen.rest.unselect(key, &[]).or(draft) {
                    Some(text) => Used::Copy(text),
                    None => view.key(key, &reply, overlay),
                }
            }
            TerminalEvent::Mouse(mouse) => {
                let mut used = view.mouse(mouse, &reply);
                for part in [&mut screen.draft, &mut screen.rest] {
                    if used == Used::Not {
                        used = part.mouse(mouse, &[]);
                    }
                }
                used
            }
            _ => Used::Not,
        };
        let surface = screen.terminal.backend_mut().inner_mut();
        match used {
            Used::Not => {}
            Used::View => return None,
            Used::Copy(text) => {
                match surface.copy(&text) {
                    Ok(copied) => {
                        let dragged = matches!(event, TerminalEvent::Mouse(_));
                        view.notify_copy(&copied, dragged);
                    }
                    Err(error) => view.notify(format!("Couldn't copy: {error}"), WARNING),
                }
                return None;
            }
            Used::Paste => {
                match surface.paste() {
                    Ok(text) => app.paste(&text),
                    Err(why) => view.notify(why.paste_notice(), WARNING),
                }
                return None;
            }
            Used::Searched { kept } => {
                if kept {
                    app.keep_whole(in_thread);
                }
                return None;
            }
        }
    }
    let command = take(app, event, blocked);
    if matches!(command, Some(Command::Submit(_) | Command::Plan(_)))
        && let Some(view) = screen.conversation.as_mut()
    {
        view.follow();
    }
    command
}

/// What `event` does to the interface, its keys kept from answering when
/// `blocked`.
fn take(app: &mut App, event: TerminalEvent, blocked: bool) -> Option<Command> {
    match event {
        TerminalEvent::Key(key) if key.kind != KeyEventKind::Release => {
            #[cfg(feature = "test-support")]
            if key.code == KeyCode::Enter {
                crate::test_support::at(crate::test_support::Point::Enter);
            }
            app.key_answering(key, blocked, Instant::now())
        }
        TerminalEvent::Paste(text) => {
            app.paste(&text);
            None
        }
        TerminalEvent::FocusGained => {
            app.focus(true);
            None
        }
        TerminalEvent::FocusLost => {
            app.focus(false);
            None
        }
        // A key's release, or the mouse outside the fullscreen view; the
        // next draw reads the size a resize left.
        TerminalEvent::Key(_) | TerminalEvent::Mouse(_) | TerminalEvent::Resize(..) => None,
    }
}

/// What the screen needs from a terminal beyond ratatui's backend.
trait Surface: Backend {
    /// Holds the terminal's display until [`Surface::end_update`]; a
    /// terminal that doesn't know the sequence ignores it.
    fn begin_update(&mut self) -> Result<(), Self::Error>;

    /// Shows what was drawn since [`Surface::begin_update`].
    fn end_update(&mut self) -> Result<(), Self::Error>;

    /// Clears the screen and the scrollback, leaving the cursor where it was.
    fn purge(&mut self) -> Result<(), Self::Error>;

    /// Switches to the alternate screen, unless it is kept up from the
    /// session before, and reports the mouse.
    fn enter_fullscreen(&mut self) -> Result<(), Self::Error>;

    /// Stops reporting the mouse and returns to the main screen as it was,
    /// then writes `line` there.
    fn leave_fullscreen(&mut self, line: Option<&str>) -> Result<(), Self::Error>;

    /// Puts `text` on the system clipboard, saying how.
    fn copy(&mut self, text: &str) -> Result<Copied, Self::Error>;

    /// The system clipboard's text.
    ///
    /// # Errors
    ///
    /// Returns why no clipboard program gave it.
    fn paste(&mut self) -> Result<String, NoProgram>;

    /// Whether bold text without a color of its own is drawn in the
    /// theme's text color, which keeps a terminal's bold color from it.
    const BOLD_IN_TEXT_COLOR: bool = true;
}

impl<W: Write> Surface for CrosstermBackend<W> {
    fn begin_update(&mut self) -> io::Result<()> {
        queue!(self, terminal::BeginSynchronizedUpdate)
    }

    fn end_update(&mut self) -> io::Result<()> {
        queue!(self, terminal::EndSynchronizedUpdate)
    }

    fn purge(&mut self) -> io::Result<()> {
        // Some terminals keep what the first clear removes from the screen
        // in their scrollback, so the purge comes after it.
        queue!(
            self,
            terminal::Clear(terminal::ClearType::All),
            terminal::Clear(terminal::ClearType::Purge)
        )
    }

    fn enter_fullscreen(&mut self) -> io::Result<()> {
        if !FULLSCREEN.load(Ordering::Relaxed) {
            queue!(self, terminal::EnterAlternateScreen)?;
            FULLSCREEN.store(true, Ordering::Relaxed);
        }
        queue!(self, EnableMouseCapture)
    }

    fn leave_fullscreen(&mut self, line: Option<&str>) -> io::Result<()> {
        FULLSCREEN.store(false, Ordering::Relaxed);
        queue!(self, DisableMouseCapture, terminal::LeaveAlternateScreen)?;
        match line {
            Some(line) => queue!(self, Print(line), Print("\r\n")),
            None => Ok(()),
        }
    }

    fn copy(&mut self, text: &str) -> io::Result<Copied> {
        let copied = clipboard::copy(text, self)?;
        Write::flush(self)?;
        Ok(copied)
    }

    fn paste(&mut self) -> Result<String, NoProgram> {
        clipboard::paste()
    }
}

/// The inline viewport and its height, or the fullscreen view.
struct Screen<B: Surface> {
    terminal: Terminal<Guarded<B>>,
    height: u16,
    /// How far each row of the last frame reaches: one past its last
    /// visible cell.
    drawn: Vec<u16>,
    /// A backend for a new viewport, from the one in use.
    fresh: fn(&B) -> B,
    /// The width the transcript was last written at.
    written: u16,
    /// When the width last changed, until the transcript is written at it.
    resized: Option<Instant>,
    /// The conversation, while the fullscreen view is shown.
    conversation: Option<Conversation>,
    /// The thread or command output drawn in the conversation's place,
    /// while one is open there.
    thread: Option<(String, Conversation)>,
    /// The draft's rows as the fullscreen view last drew them, a view of
    /// their own so that a selection stays inside them.
    draft: Conversation,
    /// The rows around the conversation and the draft that the button last
    /// went down among, as [`Screen::keep_around`] kept them.
    rest: Conversation,
    /// The fullscreen view's last frame.
    shown: Buffer,
    /// Whether collapsed output was written whole.
    expanded: bool,
}

impl<B: Surface> Screen<B> {
    /// The screen `app` is set to, at `size` on `backend`: a viewport of
    /// `height` rows under its cursor, or the fullscreen view, which leaves
    /// the main screen as it was.
    fn start(
        app: &App,
        backend: B,
        size: Size,
        height: u16,
        fresh: fn(&B) -> B,
    ) -> Result<Self, B::Error> {
        if app.screen() == settings::Screen::Scrollback {
            return Self::open(backend, size, height, fresh);
        }
        let full = TerminalOptions {
            viewport: Viewport::Fullscreen,
        };
        let terminal = Terminal::with_options(Guarded::new(backend, size), full)?;
        let mut screen = Self::with(terminal, size, height, fresh);
        screen.show_fullscreen(app, size)?;
        Ok(screen)
    }

    /// A viewport of `height` rows under the cursor of `backend`, drawn at
    /// `size`.
    fn open(backend: B, size: Size, height: u16, fresh: fn(&B) -> B) -> Result<Self, B::Error> {
        Ok(Self::with(
            viewport(backend, size, height)?,
            size,
            height,
            fresh,
        ))
    }

    fn with(terminal: Terminal<Guarded<B>>, size: Size, height: u16, fresh: fn(&B) -> B) -> Self {
        Self {
            terminal,
            height,
            drawn: Vec::new(),
            fresh,
            written: size.width,
            resized: None,
            conversation: None,
            thread: None,
            draft: Conversation::new(Vec::new(), 0),
            rest: Conversation::new(Vec::new(), 0),
            shown: Buffer::default(),
            expanded: false,
        }
    }

    /// Whether the width has stayed the same for [`QUIET`] since it last
    /// changed, so the next draw writes the transcript again.
    fn settled(&self, now: Instant) -> bool {
        self.resized
            .is_some_and(|resized| now.duration_since(resized) >= QUIET)
    }

    /// Draws one synchronized update, unless the terminal has no cell, when
    /// finished lines wait for one and nothing is drawn.
    fn draw(&mut self, app: &mut App, now: Instant) -> Result<bool, B::Error> {
        let size = self.terminal.backend().measure()?;
        if size.width == 0 || size.height == 0 {
            return Ok(false);
        }
        self.terminal.backend_mut().inner_mut().begin_update()?;
        let drawn = self.update(app, size, now);
        let backend = self.terminal.backend_mut();
        let ended = backend
            .inner_mut()
            .end_update()
            .and_then(|()| backend.flush());
        drawn.and(ended).map(|()| true)
    }

    /// Lets go of a thread view whose thread is no longer the one open.
    pub(super) fn settle_thread(&mut self, app: &App) {
        if self.thread.as_ref().map(|(key, _)| key) != app.thread_key().as_ref() {
            self.thread = None;
        }
    }

    /// Whether the view shown has search open.
    fn searching(&self) -> bool {
        self.shown_view().is_some_and(Conversation::searching)
    }

    /// Whether the notice of the view shown is due to go at `now`.
    fn notice_ended(&self, now: Instant) -> bool {
        self.shown_view().is_some_and(|view| view.notice_ended(now))
    }

    /// The fullscreen view shown: an open thread or the conversation.
    fn shown_view(&self) -> Option<&Conversation> {
        let thread = self.thread.as_ref().map(|(_, thread)| thread);
        thread.or(self.conversation.as_ref())
    }

    /// Opens search for `words` in the view shown, an open thread or the
    /// conversation; not over a list, whose keys it would take.
    pub(super) fn find(&mut self, app: &App, words: String) {
        if app.lists_open() {
            return;
        }
        let view = match (self.thread.as_mut(), self.conversation.as_mut()) {
            (Some((_, thread)), _) => Some((thread, 0)),
            (None, Some(view)) => {
                let reply = app.reply(view.width()).len();
                Some((view, reply))
            }
            (None, None) => None,
        };
        if let Some((view, reply)) = view {
            view.find(words, reply);
        }
    }

    /// Writes the finished lines above the viewport, or the whole transcript
    /// once the width has settled at a new one, then fits the viewport's
    /// height and draws it; first switches to the screen `app` is set to,
    /// and in the fullscreen view draws that instead. The size is read
    /// once, so the lines are wrapped, inserted and drawn at one size.
    fn update(&mut self, app: &mut App, size: Size, now: Instant) -> Result<(), B::Error> {
        if let Some(words) = app.take_find() {
            self.find(app, words);
        }
        // Search's state once the view shown is settled, so this frame
        // already shows what it changes.
        self.settle_thread(app);
        let shown = app.screen() == settings::Screen::Fullscreen;
        app.searching(false, shown && self.searching());
        // Ctrl+O expanded or collapsed what was written.
        let rewrite = mem::replace(&mut self.expanded, app.expanded()) != app.expanded();
        match (app.screen(), self.conversation.is_some()) {
            (settings::Screen::Fullscreen, false) => self.enter_fullscreen(app, size)?,
            (settings::Screen::Scrollback, true) => return self.return_to_scrollback(app, size),
            (settings::Screen::Fullscreen, true) | (settings::Screen::Scrollback, false) => {}
        }
        if self.conversation.is_some() {
            return self.update_fullscreen(app, size, rewrite, now).map(drop);
        }
        let previous = self.terminal.size()?;
        if size.width != previous.width {
            self.resized = Some(now);
        }
        if size != previous {
            self.follow(size)?;
        }
        let settled = self.settled(now);
        if settled {
            self.resized = None;
        }
        let finished = if (settled && size.width != self.written) || rewrite {
            self.purge(size)?;
            app.take_all_finished(size.width)
        } else {
            app.take_finished(size.width)
        };
        self.write_inline(app, size, &finished)
    }

    /// Writes `finished` above the viewport, then fits the viewport's
    /// height and draws it.
    fn write_inline(
        &mut self,
        app: &App,
        size: Size,
        finished: &[Line<'static>],
    ) -> Result<(), B::Error> {
        for chunk in finished.chunks(usize::from(u16::MAX)) {
            let count = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
            self.terminal.insert_before(count, |buffer| {
                for (y, line) in (0..count).zip(chunk) {
                    buffer.set_line(0, y, line, size.width);
                }
            })?;
        }
        let wanted = fitted(
            app.height(size.width, settings::Screen::Scrollback),
            size.height,
        );
        if wanted > self.height || (wanted < self.height && !app.working()) {
            self.reopen(wanted)?;
        }
        let frame = self.terminal.draw(|frame| {
            app.draw(frame, frame.area(), settings::Screen::Scrollback);
        })?;
        self.drawn.clear();
        self.drawn.extend(
            frame
                .buffer
                .content
                .chunks(usize::from(frame.area.width))
                .map(reach),
        );
        Ok(())
    }

    /// Clears the screen and the scrollback and opens the viewport at the
    /// top, for the transcript to be written again above it at `size`.
    fn purge(&mut self, size: Size) -> Result<(), B::Error> {
        let backend = self.terminal.backend_mut();
        backend.inner_mut().purge()?;
        backend.set_cursor_position(Position::ORIGIN)?;
        self.terminal = viewport((self.fresh)(backend.inner()), size, self.height)?;
        self.written = size.width;
        Ok(())
    }

    /// Follows the terminal to `size`, leaving the lines above the viewport
    /// as the terminal left them. A terminal that rewraps its lines to the
    /// new width moves the viewport's rows with the cursor, so the rows the
    /// last frame drew above the cursor are counted again at the new width
    /// to find where the viewport now begins, and from there down is cleared.
    /// Every terminal the interface is checked on rewraps; one that cuts
    /// lines instead, as xterm does, loses a transcript row above the
    /// viewport for each row counted twice.
    fn follow(&mut self, size: Size) -> Result<(), B::Error> {
        let top = self.terminal.get_frame().area().y;
        let placed = self.terminal.backend().cursor();
        let above = rows_above(
            &self.drawn,
            Position::new(placed.x, placed.y.saturating_sub(top)),
            size.width,
        );
        let cursor = self.terminal.get_cursor_position()?;
        let backend = self.terminal.backend_mut();
        backend.set_cursor_position(Position::new(0, cursor.y.saturating_sub(above)))?;
        self.height = fitted(usize::from(self.height), size.height);
        // Opening a viewport asks where the cursor is. A terminal that
        // doesn't hold a synchronized update would show a clear made before
        // that question until the answer came back.
        self.terminal = viewport((self.fresh)(backend.inner()), size, self.height)?;
        self.clear()
    }

    /// Clears the viewport and opens one of `height` rows where it began.
    /// The viewport replaced may fail to show its cursor as it goes; the
    /// new one sets the cursor again, so that failure is not reported.
    fn reopen(&mut self, height: u16) -> Result<(), B::Error> {
        let size = self.terminal.size()?;
        self.clear()?;
        let backend = (self.fresh)(self.terminal.backend().inner());
        self.terminal = viewport(backend, size, height)?;
        self.height = height;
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
    /// or leaves the fullscreen view, writing `line` on the main screen,
    /// and shows the cursor, returning a failure to show it, which ratatui
    /// never sees.
    fn leave(&mut self, line: Option<&str>) -> Result<(), B::Error> {
        self.thread = None;
        if self.conversation.take().is_some() {
            let backend = self.terminal.backend_mut().inner_mut();
            backend.leave_fullscreen(line)?;
            backend.flush()?;
        } else {
            self.clear()?;
        }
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
        let height = fitted(app.height(width, app.screen()), rows);
        Self::start(
            app,
            CrosstermBackend::new(io::stdout()),
            Size::new(width, rows),
            height,
            |_| CrosstermBackend::new(io::stdout()),
        )
    }

    /// Leaves the fullscreen view up, saying that the next session is
    /// starting. The terminal is otherwise the shell's until then, so Ctrl+C
    /// is a signal and not a key nothing reads.
    fn hold(&mut self, app: &mut App) -> io::Result<()> {
        let thread = self.thread.as_mut().map(|(_, thread)| thread);
        if let Some(view) = thread.or(self.conversation.as_mut()) {
            view.notify(format!("Starting{}", crate::mark::ellipsis()), NOTICE);
        }
        self.draw(app, Instant::now())?;
        hand_back()
    }
}

/// Makes the terminal the shell's again but for the fullscreen view, which
/// stays up.
fn hand_back() -> io::Result<()> {
    let mut out = io::stdout();
    queue!(out, DisableMouseCapture)?;
    reset(&mut out)?;
    terminal::disable_raw_mode()
}

/// A terminal drawing an inline viewport of `height` rows under the cursor
/// of `backend`, at `size`.
fn viewport<B: Surface>(
    backend: B,
    size: Size,
    height: u16,
) -> Result<Terminal<Guarded<B>>, B::Error> {
    Terminal::with_options(
        Guarded::new(backend, size),
        TerminalOptions {
            viewport: Viewport::Inline(height),
        },
    )
}

/// One past the last visible cell of `row`, a painted blank among them.
fn reach(row: &[Cell]) -> u16 {
    let end = row
        .iter()
        .rposition(|cell| cell.symbol() != " " || cell.bg != Color::Reset)
        .map_or(0, |last| last + 1);
    u16::try_from(end).unwrap_or(u16::MAX)
}

/// The rows a terminal that rewraps to `width` gives the drawn rows above
/// `cursor`, a position within them, and the cursor's own row before it.
fn rows_above(drawn: &[u16], cursor: Position, width: u16) -> u16 {
    drawn
        .iter()
        .take(usize::from(cursor.y))
        .map(|&reach| reach.div_ceil(width).max(1))
        .fold(cursor.x / width, u16::saturating_add)
}

/// `wanted` rows, at least the fixed rows and at most the terminal's.
fn fitted(wanted: usize, rows: u16) -> u16 {
    u16::try_from(wanted)
        .unwrap_or(u16::MAX)
        .clamp(3, rows.max(3))
}

/// The terminal as [`run`] set it up or left it for the next session;
/// dropped, it is the shell's again.
#[must_use]
pub struct Restore(());

impl Drop for Restore {
    fn drop(&mut self) {
        activity::run(|| restore_terminal(None));
    }
}

/// Stops interface activity, leaves raw mode and paste, and shows the cursor.
/// Restoration is best effort because a panic has no further error-reporting path.
pub fn restore() {
    activity::stop(|| restore_terminal(Some(CONTINUE)));
}

fn restore_terminal(line: Option<&str>) {
    let _ = undo(io::stdout(), line);
    // Last, since on Windows stopping the mouse brings raw mode back.
    let _ = terminal::disable_raw_mode();
}

/// Writes to `out` what undoes the interface on the screen: the fullscreen
/// view, if it is shown, left for `line` on the main screen, then the rest,
/// as [`reset`] does.
fn undo<W: Write>(out: W, line: Option<&str>) -> io::Result<()> {
    let mut backend = CrosstermBackend::new(out);
    if FULLSCREEN.load(Ordering::Relaxed) {
        backend.leave_fullscreen(line)?;
    }
    reset(&mut backend)
}

/// Writes to `out` what stops paste and focus reports, clears the tab title
/// and shows the cursor.
fn reset<W: Write>(out: &mut W) -> io::Result<()> {
    execute!(
        out,
        DisableBracketedPaste,
        DisableFocusChange,
        terminal::SetTitle(""),
        cursor::Show
    )
}

#[cfg(test)]
mod tests;
