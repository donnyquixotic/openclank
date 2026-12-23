//! The fullscreen view, on the terminal's alternate screen: every finished
//! unit wrapped to the screen's width, then the reply still arriving, shown
//! in the rows above the viewport's contents. The view follows the newest
//! row until it is scrolled up, and then keeps the row at its top there,
//! through new output and resizes, with a "Jump to bottom" row at its foot,
//! until it is jumped or scrolled to the bottom or a message is sent. The
//! `/` menu and a list opened from the input are drawn over the foot of the
//! conversation, which stays where it is. A drag selects text in the
//! part it began in, the conversation, the draft or what is around them,
//! which is copied on release, and a right-click pastes; how either went
//! shows over the status line for a moment.

use std::time::{Duration, Instant};

use ratatui::backend::{Backend, ClearType};
use ratatui::buffer::{Buffer, CellWidth};
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Position, Rect, Size};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::{Frame, Terminal, TerminalOptions, Viewport};
use unicode_segmentation::UnicodeSegmentation;

use super::clipboard::Copied;
use super::guarded::Guarded;
use super::{Screen, Surface, fitted};
use crate::app::App;
use crate::row::Join;
use crate::screen::Fitted;
use crate::settings;
use crate::theme::{self, Role};

mod search;

/// How many rows a notch of the wheel scrolls.
const NOTCH: isize = 3;

/// How long a notice shows.
pub(super) const NOTICE: Duration = Duration::from_secs(2);

/// How long a notice shows that asks for an install or says a copy or
/// paste failed.
pub(super) const WARNING: Duration = Duration::from_secs(6);

/// The foot row while the view is scrolled up.
pub(super) const JUMP: &str = "Jump to bottom";

/// The finished units and where the view is among them.
pub(super) struct Conversation {
    units: Vec<Vec<Fitted>>,
    /// The width the units are wrapped to.
    width: u16,
    /// The unit and its row at the top of the view while scrolled up; a
    /// unit past the last finished one is the reply. `None` while
    /// following.
    top: Option<(usize, usize)>,
    /// How many units finished since the view was scrolled up.
    unseen: usize,
    /// Where the last frame drew the conversation.
    area: Rect,
    /// The screen row past the last not covered there by the jump row,
    /// search or a list.
    end: u16,
    selection: Option<Selection>,
    /// A line over the status row, such as how a copy went.
    notice: Option<Notice>,
    search: Option<search::Search>,
    /// The number of the first line, counted from the first the output ever
    /// had: a command's output drops its oldest lines.
    pub(super) first_line: usize,
}

/// A line over the status row and how long it shows.
struct Notice {
    text: String,
    lasts: Duration,
    /// `lasts` after the first frame that shows it.
    until: Option<Instant>,
    /// Whether it says how the copy a drag made went.
    dragged: bool,
}

/// Text marked by a drag, from where it began to where it is now.
#[derive(Clone, Copy)]
struct Selection {
    anchor: Point,
    head: Point,
    /// Whether the button is still held.
    dragging: bool,
}

/// A cell of the conversation: its row among all the rows, and its column.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Point {
    row: usize,
    column: u16,
}

/// What a key or the mouse did in the view.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Used {
    /// Nothing; a key goes on to the interface.
    Not,
    /// It moved the view or changed what is selected.
    View,
    /// It asks for this text to be copied.
    Copy(String),
    /// It asks for the clipboard to be pasted into the input.
    Paste,
    /// It closed search, keeping its place or putting the view back.
    Searched { kept: bool },
}

impl Conversation {
    /// The view of `units`, wrapped to `width`, following.
    pub(super) const fn new(units: Vec<Vec<Fitted>>, width: u16) -> Self {
        Self {
            units,
            width,
            top: None,
            unseen: 0,
            area: Rect::ZERO,
            end: 0,
            selection: None,
            notice: None,
            search: None,
            first_line: 0,
        }
    }

    /// The width the units are wrapped to.
    pub(super) const fn width(&self) -> u16 {
        self.width
    }

    /// Adds `units`, finished since the last call, counting them while
    /// scrolled up.
    pub(super) fn extend(&mut self, units: Vec<Vec<Fitted>>) {
        if self.top.is_some() {
            self.unseen += units.iter().filter(|unit| !unit.is_empty()).count();
        }
        self.units.extend(units);
    }

    /// Replaces the units with every one wrapped to `width`, keeping the
    /// unit at the top of a scrolled view there; a selection doesn't
    /// survive the new rows.
    pub(super) fn rewrap(&mut self, units: Vec<Vec<Fitted>>, width: u16) {
        self.units = units;
        self.width = width;
        self.selection = None;
        if let Some((unit, row)) = &mut self.top {
            let rows = self.units.get(*unit).map_or(0, Vec::len);
            *row = (*row).min(rows.saturating_sub(1));
        }
    }

    /// Replaces the units with `units`, wrapped to the same width, keeping a
    /// selection whose rows didn't change.
    pub(super) fn replace(&mut self, units: Vec<Vec<Fitted>>) {
        let selection = self.selection.filter(|selection| {
            let (from, to) = selection.ends();
            let count = to.row - from.row + 1;
            lines(&self.units, from.row, count).eq(lines(&units, from.row, count))
        });
        self.rewrap(units, self.width);
        self.selection = selection;
    }

    /// Says `text` over the status row for `lasts` from the first frame
    /// that shows it, or until a key. A typed character leaves a
    /// [`WARNING`] up; other keys may change the status row under it.
    pub(super) fn notify(&mut self, text: String, lasts: Duration) {
        self.notice = Some(Notice {
            text,
            lasts,
            until: None,
            dragged: false,
        });
    }

    /// Says how a copy went, as [`Self::notify`] does, `dragged` saying
    /// whether a drag made it.
    pub(super) fn notify_copy(&mut self, copied: &Copied, dragged: bool) {
        self.notice = Some(Notice {
            text: copied.notice(),
            lasts: copied.lasts(),
            until: None,
            dragged,
        });
    }

    /// The notice shown at `now`, if it hasn't gone.
    fn notice(&mut self, now: Instant) -> Option<&str> {
        let notice = self.notice.as_mut()?;
        if *notice.until.get_or_insert(now + notice.lasts) <= now {
            self.notice = None;
        }
        self.notice.as_ref().map(|notice| notice.text.as_str())
    }

    /// Whether a notice shown is due to go at `now`.
    pub(super) fn notice_ended(&self, now: Instant) -> bool {
        self.notice
            .as_ref()
            .and_then(|notice| notice.until)
            .is_some_and(|until| until <= now)
    }

    /// What `key` does to the view, with `reply` rows after the finished
    /// ones and `overlay` saying whether a dialog, menu or search takes Esc
    /// first. Ctrl+C copies a selection; any key clears it. While scrolled
    /// up, Esc and End jump to the bottom, and End still reaches the input.
    pub(super) fn key(&mut self, key: KeyEvent, reply: &[Fitted], overlay: bool) -> Used {
        let half = isize::try_from(self.area.height / 2).map_or(isize::MAX, |half| half.max(1));
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let typed = matches!(key.code, KeyCode::Char(_))
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let gone = self
            .notice
            .take_if(|notice| !typed || notice.lasts < WARNING);
        if self.search.is_some() && !control {
            return self.search_key(key, reply.len());
        }
        if let Some(text) = self.unselect(key, reply) {
            return Used::Copy(text);
        }
        match key.code {
            // It meant the text the drag copied, whose selection is gone.
            KeyCode::Char('c') if control && gone.is_some_and(|notice| notice.dragged) => {}
            KeyCode::PageUp => self.scroll(-half, reply.len()),
            KeyCode::PageDown => self.scroll(half, reply.len()),
            KeyCode::Home if control => {
                if self.rows(reply.len()) > usize::from(self.area.height) {
                    self.scroll_to((0, 0));
                }
            }
            KeyCode::End if control => self.follow(),
            KeyCode::Esc if self.top.is_some() && !overlay => self.follow(),
            KeyCode::End if self.top.is_some() => {
                self.follow();
                return Used::Not;
            }
            _ => return Used::Not,
        }
        Used::View
    }

    /// Clears the selection, giving its text, unless blank, on Ctrl+C.
    pub(super) fn unselect(&mut self, key: KeyEvent, reply: &[Fitted]) -> Option<String> {
        let ctrl_c =
            key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c');
        let selection = self.selection.take().filter(|_| ctrl_c)?;
        Some(self.text(selection, reply)).filter(|text| !text.trim().is_empty())
    }

    /// What the mouse does to the view, with `reply` rows after the
    /// finished ones: the wheel scrolls, a click on the foot row jumps to
    /// the bottom, a drag selects and its release copies, and a
    /// right-click pastes.
    pub(super) fn mouse(&mut self, mouse: MouseEvent, reply: &[Fitted]) -> Used {
        // The draft's prompt and hang, before its area, count as its first column.
        let at = Position::new(mouse.column.max(self.area.x), mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll(-NOTCH, reply.len()),
            MouseEventKind::ScrollDown => self.scroll(NOTCH, reply.len()),
            MouseEventKind::Down(MouseButton::Right) => return Used::Paste,
            MouseEventKind::Down(MouseButton::Left) => {
                self.selection = None;
                let jump = self.top.is_some() && self.search.is_none() && self.end == self.foot();
                if jump && at.y == self.end {
                    self.follow();
                } else if at.y >= self.end || !self.area.contains(at) {
                    return Used::Not;
                } else {
                    let point = self.point(at, reply.len());
                    self.selection = Some(Selection {
                        anchor: point,
                        head: point,
                        dragging: true,
                    });
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let head = self.point(at, reply.len());
                match &mut self.selection {
                    Some(selection) if selection.dragging => selection.head = head,
                    _ => return Used::Not,
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                return match self.selection.take() {
                    Some(selection) if selection.dragging => {
                        let text = self.text(selection, reply);
                        // A click selects nothing, nor does a drag over blanks.
                        if selection.anchor == selection.head || text.trim().is_empty() {
                            return Used::View;
                        }
                        self.selection = Some(Selection {
                            dragging: false,
                            ..selection
                        });
                        Used::Copy(text)
                    }
                    _ => Used::Not,
                };
            }
            _ => return Used::Not,
        }
        Used::View
    }

    /// Follows the newest row again.
    pub(super) const fn follow(&mut self) {
        self.top = None;
        self.unseen = 0;
    }

    /// Draws the rows in view into `area` of `frame`, with `reply` below
    /// the finished units, the selection reversed, and at its foot search
    /// or the jump row while scrolled up.
    pub(super) fn draw(&mut self, frame: &mut Frame<'_>, area: Rect, reply: &[Fitted]) {
        self.area = area;
        self.search_again(reply);
        let room = usize::from(area.height);
        // Rows that all fit leave nothing below to jump to.
        if self.rows(reply.len()) <= room {
            self.follow();
        }
        let top = self.top_row(reply.len());
        let mut shown: Vec<Line<'static>> = self
            .units
            .iter()
            .flatten()
            .chain(reply)
            .skip(top)
            .take(room)
            .map(|(line, _)| line.clone())
            .collect();
        let foot = self.search_foot().or_else(|| self.top.map(|_| self.jump()));
        let marked = Rect {
            height: area.height.saturating_sub(u16::from(foot.is_some())),
            ..area
        };
        if let Some(foot) = foot
            && room > 0
        {
            shown.truncate(room - 1);
            shown.resize(room - 1, Line::default());
            shown.push(Line::styled(foot, theme::style(Role::Dim)));
        }
        frame.render_widget(Paragraph::new(shown), area);
        self.mark_matches(frame.buffer_mut(), marked, top);
        self.end = marked.bottom();
        self.mark(frame.buffer_mut(), top);
    }

    /// Shows this over all of `area`.
    const fn place(&mut self, area: Rect) {
        self.area = area;
        self.end = area.bottom();
    }

    /// Reverses the selection where it was drawn, from row `top` on.
    fn mark(&self, buffer: &mut Buffer, top: usize) {
        let area = self.area.intersection(buffer.area);
        if let Some(selection) = self.selection {
            for y in area.top()..area.bottom() {
                let row = top + usize::from(y - area.y);
                let Some((from, to)) = selection.columns(row) else {
                    continue;
                };
                let stop = area.right().min(area.x.saturating_add(to));
                for x in area.x.saturating_add(from)..stop {
                    buffer[(x, y)].modifier.insert(Modifier::REVERSED);
                }
            }
        }
    }

    /// The jump row, with the count of units that finished out of view.
    fn jump(&self) -> String {
        let arrow = crate::mark::down();
        match self.unseen {
            0 => format!("{arrow} {JUMP}"),
            1 => format!("{arrow} {JUMP}{}1 new message", crate::mark::separator()),
            count => format!(
                "{arrow} {JUMP}{}{count} new messages",
                crate::mark::separator()
            ),
        }
    }

    /// The screen row the foot line takes.
    const fn foot(&self) -> u16 {
        self.area.bottom().saturating_sub(1)
    }

    /// The conversation's cell at `at` on the screen, held inside the view.
    fn point(&self, at: Position, reply: usize) -> Point {
        let y = at.y.min(self.end.saturating_sub(1)).max(self.area.top());
        Point {
            row: self.top_row(reply) + usize::from(y - self.area.y),
            column: at.x.saturating_sub(self.area.x),
        }
    }

    /// The text `selection` covers, without trailing spaces: the rows a
    /// line was wrapped into join back into it, leaving out the wrapped
    /// rows' indent, and the lines go one to a line.
    fn text(&self, selection: Selection, reply: &[Fitted]) -> String {
        let (start, end) = selection.ends();
        let mut text = String::new();
        let rows = self.units.iter().flatten().chain(reply).enumerate();
        for (row, (line, join)) in rows.skip(start.row).take(end.row - start.row + 1) {
            let Some((from, to)) = selection.columns(row) else {
                continue;
            };
            let from = match *join {
                Join::Wrapped { hang, space } if row > start.row => {
                    if space {
                        text.push(' ');
                    }
                    from.max(hang)
                }
                Join::New | Join::Wrapped { .. } => {
                    if row > start.row {
                        text.push('\n');
                    }
                    from
                }
            };
            text.push_str(cells(line, from, to).trim_end());
        }
        text
    }

    /// How many rows of output the view shows: all of its rows but the foot
    /// row, while search or the jump row takes it.
    fn room(&self) -> usize {
        let foot = self.search.is_some() || self.top.is_some();
        usize::from(self.area.height).saturating_sub(usize::from(foot))
    }

    /// The first row in view, with `reply` rows after the finished ones.
    fn top_row(&self, reply: usize) -> usize {
        let last = self.rows(reply).saturating_sub(self.room());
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
        let last = self.rows(reply).saturating_sub(self.room());
        let row = self.top_row(reply).saturating_add_signed(by);
        if row < last {
            self.scroll_to(self.unit_at(row));
        } else {
            self.follow();
        }
    }

    /// Scrolls up to `top`, the unit and its row.
    const fn scroll_to(&mut self, top: (usize, usize)) {
        if self.top.is_none() {
            self.unseen = 0;
        }
        self.top = Some(top);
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

impl Selection {
    /// Where it starts and ends, in reading order.
    fn ends(self) -> (Point, Point) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// The columns it covers in `row`, from the first to one past the last.
    fn columns(self, row: usize) -> Option<(u16, u16)> {
        let (start, end) = self.ends();
        if row < start.row || row > end.row {
            return None;
        }
        let from = if row == start.row { start.column } else { 0 };
        let to = if row == end.row {
            end.column.saturating_add(1)
        } else {
            u16::MAX
        };
        Some((from, to))
    }
}

/// The graphemes of `line` that start in the columns from `from` to before
/// `to`.
fn cells(line: &Line<'_>, from: u16, to: u16) -> String {
    let mut column = 0_u16;
    let mut text = String::new();
    for grapheme in line
        .spans
        .iter()
        .flat_map(|span| span.content.graphemes(true))
    {
        if (from..to).contains(&column) {
            text.push_str(grapheme);
        }
        column = column.saturating_add(grapheme.cell_width());
    }
    text
}

impl<B: Surface> Screen<B> {
    /// Clears the viewport and shows the fullscreen view of every finished
    /// unit at `size`.
    pub(super) fn enter_fullscreen(&mut self, app: &App, size: Size) -> Result<(), B::Error> {
        self.clear()?;
        self.show_fullscreen(app, size)
    }

    /// Switches to the alternate screen and shows the fullscreen view of
    /// every finished unit at `size` there.
    pub(super) fn show_fullscreen(&mut self, app: &App, size: Size) -> Result<(), B::Error> {
        self.terminal.backend_mut().inner_mut().enter_fullscreen()?;
        self.conversation = Some(Conversation::new(
            app.finished_units(0, size.width),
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
        self.thread = None;
        self.resized = None;
        self.purge(size)?;
        let all = app.take_all_finished(size.width);
        self.write_inline(app, size, &all)
    }

    /// A fullscreen terminal at `size`, its screen cleared, so its first
    /// frame is drawn whole. The backend clears it, since ratatui's clear
    /// asks the terminal where the cursor is.
    fn open_fullscreen(&mut self, size: Size) -> Result<(), B::Error> {
        self.rest.selection = None;
        let backend = Guarded::new((self.fresh)(self.terminal.backend().inner()), size);
        self.terminal = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Fullscreen,
            },
        )?;
        self.terminal.backend_mut().clear_region(ClearType::All)
    }

    /// Draws the conversation above the viewport's contents, at `size` and
    /// `now`; a new width, or a `rewrite`, wraps every unit to it again.
    /// Returns whether the question open, if any, was drawn whole.
    pub(super) fn update_fullscreen(
        &mut self,
        app: &App,
        size: Size,
        rewrite: bool,
        now: Instant,
    ) -> Result<bool, B::Error> {
        if size != self.terminal.size()? {
            self.open_fullscreen(size)?;
        }
        let Some(conversation) = self.conversation.as_mut() else {
            return Ok(false);
        };
        if size.width == conversation.width() && !rewrite {
            conversation.extend(app.finished_units(conversation.units.len(), size.width));
        } else {
            conversation.rewrap(app.finished_units(0, size.width), size.width);
        }
        // A thread opens following its newest row, a file of `/diff` at its
        // first, and each keeps its place while it stays open.
        let opened = app.thread(size.width);
        if self.thread.as_ref().map(|(task, _)| task) != opened.as_ref().map(|(task, ..)| task) {
            self.thread = None;
        }
        let thread = opened.map(|(task, head, units, first_line)| {
            let (_, view) = self.thread.get_or_insert_with(|| {
                let mut view = Conversation::new(Vec::new(), size.width);
                if task.starts_with("file") {
                    view.scroll_to((0, 0));
                }
                (task, view)
            });
            view.first_line = first_line;
            if view.width != size.width {
                view.rewrap(units, size.width);
            } else if view.units != units {
                view.replace(units);
            }
            (head, view)
        });
        let reply = app.reply(size.width);
        let listed = app.listed(size.width);
        let input = Constraint::Length(fitted(
            app.height(size.width, settings::Screen::Fullscreen),
            size.height,
        ));
        let mut question_shown = false;
        let drawn = self.terminal.draw(|frame| {
            let [above, below] = Layout::vertical([Constraint::Fill(1), input]).areas(frame.area());
            let view = if let Some((head, view)) = thread {
                let [head_area, rest] =
                    Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(above);
                frame.render_widget(Paragraph::new(head), head_area);
                view.draw(frame, rest, &[]);
                view
            } else {
                conversation.draw(frame, above, &reply);
                conversation
            };
            view.end = view.end.min(draw_over(frame, above, listed));
            let drawn = app.draw(frame, below, settings::Screen::Fullscreen);
            question_shown = drawn.question_shown;
            let buffer = frame.buffer_mut();
            self.draft.replace(vec![drawn.draft]);
            self.draft.place(drawn.draft_area);
            self.draft.mark(buffer, 0);
            // Rows kept during a drag; after it, they are those shown.
            if self.rest.selection.is_some_and(|held| !held.dragging) {
                self.rest.replace(vec![rows_in(buffer, self.rest.area)]);
            }
            self.rest.mark(buffer, 0);
            if let Some(notice) = view.notice(now)
                && let Some(status) = below.rows().next_back()
            {
                frame.render_widget(Clear, status);
                frame.render_widget(
                    Paragraph::new(notice).style(theme::style(Role::Dim)),
                    status,
                );
            }
        })?;
        self.shown.clone_from(drawn.buffer);
        Ok(question_shown)
    }

    /// Keeps the rows around screen row `row`, up to the conversation and
    /// the rule over the draft, as they are now, for a drag there to select.
    pub(super) fn keep_around(&mut self, row: u16) {
        let (screen, draft) = (self.shown.area, self.draft.area);
        let Some((top, end)) = self.shown_view().map(|view| (view.area.y, view.end)) else {
            return;
        };
        let (from, to) = if row < top {
            (screen.y, top)
        } else if row < draft.bottom() {
            (end, draft.y.saturating_sub(1))
        } else {
            (draft.bottom(), screen.bottom())
        };
        let area = Rect::new(screen.x, from, screen.width, to.saturating_sub(from));
        self.rest
            .rewrap(vec![rows_in(&self.shown, area)], screen.width);
        self.rest.place(area);
        self.draft.selection = None;
    }
}

/// The rows of `area` as `buffer` shows them, a span to each character.
fn rows_in(buffer: &Buffer, area: Rect) -> Vec<Fitted> {
    let area = area.intersection(buffer.area);
    let line = |y| {
        let mut spans = Vec::new();
        let mut x = area.x;
        while x < area.right() {
            let symbol = buffer[(x, y)].symbol();
            spans.push(Span::raw(symbol.to_owned()));
            // The cells after a wide character are blank.
            x += symbol.cell_width().max(1);
        }
        (Line::from(spans), Join::New)
    };
    (area.top()..area.bottom()).map(line).collect()
}

/// The `count` lines of `units` from the line `from` on.
fn lines(units: &[Vec<Fitted>], from: usize, count: usize) -> impl Iterator<Item = &Line<'static>> {
    units
        .iter()
        .flatten()
        .skip(from)
        .take(count)
        .map(|(line, _)| line)
}

/// Draws the list's `lines` over the foot of `area` with a blank row above
/// them, so the conversation keeps its place under them; when they don't
/// all fit, their last rows, but none past the line where the selection
/// begins. Returns the first screen row it covers.
fn draw_over(
    frame: &mut Frame<'_>,
    area: Rect,
    (mut lines, selected): (Vec<Line<'static>>, Option<usize>),
) -> u16 {
    if lines.is_empty() {
        return area.bottom();
    }
    let room = usize::from(area.height);
    let older = lines
        .len()
        .saturating_sub(room)
        .min(selected.unwrap_or(usize::MAX));
    lines.drain(..older);
    lines.truncate(room);
    let foot = |rows: usize| {
        let height = u16::try_from(rows).unwrap_or(area.height);
        Rect {
            y: area.bottom() - height,
            height,
            ..area
        }
    };
    let shown = lines.len();
    let covered = foot((shown + 1).min(room));
    frame.render_widget(Clear, covered);
    frame.render_widget(Paragraph::new(lines), foot(shown));
    covered.y
}
