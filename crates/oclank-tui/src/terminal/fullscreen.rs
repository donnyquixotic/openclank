//! The fullscreen view, on the terminal's alternate screen: every finished
//! unit wrapped to the screen's width, then the reply still arriving, shown
//! in the rows above the viewport's contents. The view follows the newest row until it is
//! scrolled up, and then keeps the row at its top there, through new output
//! and resizes, until it is scrolled to the bottom or a message is sent.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::layout::{Constraint, Layout, Rect, Size};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal, TerminalOptions, Viewport};

use super::guarded::Guarded;
use super::{Screen, Surface, fitted};
use crate::app::App;

/// How many rows a notch of the wheel scrolls.
const NOTCH: isize = 3;

/// Shown above the input while the view is scrolled up.
pub(super) const SCROLLED: &str = "Scrolled up. Ctrl+End returns to the latest.";

/// Shown after the first plain drag, which selects nothing while the mouse
/// is captured.
pub(super) const SELECT: &str = "Hold Shift (Option in iTerm2, Fn in Terminal.app) to select text.";

/// The finished units and where the view is among them.
pub(super) struct Conversation {
    units: Vec<Vec<Line<'static>>>,
    /// The width the units are wrapped to.
    width: u16,
    /// The unit and its row at the top of the view while scrolled up; a
    /// unit past the last finished one is the reply. `None` while
    /// following.
    top: Option<(usize, usize)>,
    /// The rows the last frame gave the conversation.
    room: usize,
    hint: Hint,
}

/// Whether the hint about selecting has been shown.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hint {
    Unseen,
    Showing,
    Seen,
}

impl Conversation {
    /// The view of `units`, wrapped to `width`, following.
    pub(super) const fn new(units: Vec<Vec<Line<'static>>>, width: u16) -> Self {
        Self {
            units,
            width,
            top: None,
            room: 0,
            hint: Hint::Unseen,
        }
    }

    /// The width the units are wrapped to.
    pub(super) const fn width(&self) -> u16 {
        self.width
    }

    /// Adds `units`, finished since the last call.
    pub(super) fn extend(&mut self, units: Vec<Vec<Line<'static>>>) {
        self.units.extend(units);
    }

    /// Replaces the units with every one wrapped to `width`, keeping the
    /// unit at the top of a scrolled view there.
    pub(super) fn rewrap(&mut self, units: Vec<Vec<Line<'static>>>, width: u16) {
        self.units = units;
        self.width = width;
        if let Some((unit, row)) = &mut self.top {
            let rows = self.units.get(*unit).map_or(0, Vec::len);
            *row = (*row).min(rows.saturating_sub(1));
        }
    }

    /// Scrolls for `key`, with `reply` rows after the finished ones, and
    /// says whether it was one of the view's keys.
    pub(super) fn key(&mut self, key: KeyEvent, reply: usize) -> bool {
        let half = isize::try_from(self.room / 2).unwrap_or(isize::MAX).max(1);
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        self.hide_hint();
        match key.code {
            KeyCode::PageUp => self.scroll(-half, reply),
            KeyCode::PageDown => self.scroll(half, reply),
            KeyCode::Home if control => {
                self.top = (self.rows(reply) > self.room).then_some((0, 0));
            }
            KeyCode::End if control => self.top = None,
            _ => return false,
        }
        true
    }

    /// Scrolls for the wheel, with `reply` rows after the finished ones;
    /// the first plain drag shows how to select.
    pub(super) fn mouse(&mut self, mouse: MouseEvent, reply: usize) {
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.hide_hint();
                self.scroll(-NOTCH, reply);
            }
            MouseEventKind::ScrollDown => {
                self.hide_hint();
                self.scroll(NOTCH, reply);
            }
            MouseEventKind::Drag(_)
                if self.hint == Hint::Unseen && !mouse.modifiers.contains(KeyModifiers::SHIFT) =>
            {
                self.hint = Hint::Showing;
            }
            _ => {}
        }
    }

    fn hide_hint(&mut self) {
        if self.hint == Hint::Showing {
            self.hint = Hint::Seen;
        }
    }

    /// Follows the newest row again.
    pub(super) const fn follow(&mut self) {
        self.top = None;
    }

    /// Draws the rows in view into `area` of `frame`, with `reply` below
    /// the finished units, and a dim line at its foot while scrolled up or
    /// showing the hint.
    pub(super) fn draw(&mut self, frame: &mut Frame<'_>, area: Rect, reply: &[Line<'static>]) {
        self.room = usize::from(area.height);
        let top = self.top_row(reply.len());
        let mut shown: Vec<Line<'static>> = self
            .units
            .iter()
            .flatten()
            .chain(reply)
            .skip(top)
            .take(self.room)
            .cloned()
            .collect();
        let notice = match (self.hint, self.top) {
            (Hint::Showing, _) => Some(SELECT),
            (_, Some(_)) => Some(SCROLLED),
            (_, None) => None,
        };
        if let Some(notice) = notice
            && self.room > 0
        {
            shown.truncate(self.room - 1);
            shown.resize(self.room - 1, Line::default());
            shown.push(Line::styled(
                notice,
                Style::new().add_modifier(Modifier::DIM),
            ));
        }
        frame.render_widget(Paragraph::new(shown), area);
    }

    /// The first row in view, with `reply` rows after the finished ones.
    fn top_row(&self, reply: usize) -> usize {
        let last = self.rows(reply).saturating_sub(self.room);
        self.top.map_or(last, |(unit, row)| {
            let start: usize = self.units.iter().take(unit).map(Vec::len).sum();
            (start + row).min(last)
        })
    }

    fn rows(&self, reply: usize) -> usize {
        self.units.iter().map(Vec::len).sum::<usize>() + reply
    }

    /// Moves the view `by` rows, stopping at both ends; at the bottom it
    /// follows again.
    fn scroll(&mut self, by: isize, reply: usize) {
        let last = self.rows(reply).saturating_sub(self.room);
        let row = self.top_row(reply).saturating_add_signed(by);
        self.top = (row < last).then(|| self.unit_at(row));
    }

    /// The unit holding `row` and the row within it; past the finished
    /// units, the reply's.
    fn unit_at(&self, mut row: usize) -> (usize, usize) {
        for (index, unit) in self.units.iter().enumerate() {
            if row < unit.len() {
                return (index, row);
            }
            row -= unit.len();
        }
        (self.units.len(), row)
    }
}

impl<B: Surface> Screen<B> {
    /// Clears the viewport and shows the fullscreen view of every finished
    /// unit at `size`.
    pub(super) fn enter_fullscreen(&mut self, app: &mut App, size: Size) -> Result<(), B::Error> {
        self.clear()?;
        self.terminal.backend_mut().inner_mut().enter_fullscreen()?;
        self.conversation = Some(Conversation::new(
            app.take_all_finished_units(size.width),
            size.width,
        ));
        self.open_fullscreen(size)
    }

    /// Leaves the fullscreen view for the main screen, then clears it and
    /// its scrollback and writes the transcript there, as after a resize.
    pub(super) fn return_to_scrollback(
        &mut self,
        app: &mut App,
        size: Size,
    ) -> Result<(), B::Error> {
        self.terminal
            .backend_mut()
            .inner_mut()
            .leave_fullscreen(None)?;
        self.conversation = None;
        self.resized = None;
        self.purge(size)?;
        let all = app.take_all_finished(size.width);
        self.write_inline(app, size, &all)
    }

    /// A fullscreen terminal at `size`, its screen cleared, so its first
    /// frame is drawn whole.
    fn open_fullscreen(&mut self, size: Size) -> Result<(), B::Error> {
        let backend = Guarded::new((self.fresh)(self.terminal.backend().inner()), size);
        self.terminal = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Fullscreen,
            },
        )?;
        self.terminal.clear()
    }

    /// Draws the conversation above the viewport's contents, at `size`;
    /// a new width wraps every unit to it again.
    pub(super) fn update_fullscreen(&mut self, app: &mut App, size: Size) -> Result<(), B::Error> {
        if size != self.terminal.size()? {
            self.open_fullscreen(size)?;
        }
        let Some(conversation) = self.conversation.as_mut() else {
            return Ok(());
        };
        if size.width == conversation.width() {
            conversation.extend(app.take_finished_units(size.width));
        } else {
            conversation.rewrap(app.take_all_finished_units(size.width), size.width);
        }
        let reply = app.reply(size.width);
        let input = Constraint::Length(fitted(app.height(size.width), size.height));
        self.terminal.draw(|frame| {
            let [above, below] = Layout::vertical([Constraint::Fill(1), input]).areas(frame.area());
            conversation.draw(frame, above, &reply);
            app.draw(frame, below);
        })?;
        Ok(())
    }
}
