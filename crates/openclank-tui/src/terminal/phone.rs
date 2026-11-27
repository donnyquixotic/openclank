//! The connected phone's own screen: the fullscreen view of the same
//! session at the size the phone's page reports, with its own scroll
//! position, drawn into updates of cells that remote sends to the page. A
//! new connection of a phone gets a new screen, so its first update is
//! whole.

use std::io;
use std::mem;

use openclank_noise::update::{BOLD, CROSSED_OUT, DIM, ITALIC, REVERSED, UNDERLINED};
use openclank_noise::{Cell, Color, Style, Update};
use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::{Cell as BufferCell, CellWidth};
use ratatui::layout::{Position, Size};
use ratatui::style::{Color as BufferColor, Modifier};
use ratatui::{Terminal, TerminalOptions, Viewport};

use super::clipboard::Copied;
use super::guarded::Guarded;
use super::{Screen, Surface};
use crate::app::App;

/// A backend that draws into updates for the phone's page.
pub(super) struct Phone {
    size: Size,
    /// Whether the screen was cleared since the last update, which is then
    /// whole.
    whole: bool,
    cells: Vec<Cell>,
    cursor: Position,
    cursor_shown: bool,
    /// Where the last update put the cursor.
    sent_cursor: Option<(u16, u16)>,
    /// The updates drawn, until taken.
    updates: Vec<Update>,
}

/// The phone's screen, and the connection it was made for.
pub(super) struct Attached {
    attachment: u64,
    screen: Screen<Phone>,
}

/// Draws the connected phone's screen when it has just connected, its size
/// changed or `changed` says the interface did, and hands remote what was
/// drawn; with no phone connected, its screen goes.
///
/// # Errors
///
/// Returns a failure to draw, which a phone's screen never has.
pub(super) fn draw(app: &mut App, phone: &mut Option<Attached>, changed: bool) -> io::Result<()> {
    let Some(shown) = app
        .phone()
        .filter(|shown| shown.width > 0 && shown.height > 0)
    else {
        *phone = None;
        return Ok(());
    };
    let size = Size::new(shown.width, shown.height);
    let mut fresh = false;
    let attached = match phone {
        Some(attached) if attached.attachment == shown.attachment => attached,
        _ => {
            fresh = true;
            phone.insert(Attached {
                attachment: shown.attachment,
                screen: Screen::phone(app, size)?,
            })
        }
    };
    let backend = attached.screen.terminal.backend_mut();
    let resized = backend.measure()? != size;
    backend.inner_mut().size = size;
    if fresh || resized || changed {
        attached.screen.draw_phone(app)?;
    }
    let updates = mem::take(&mut attached.screen.terminal.backend_mut().inner_mut().updates);
    for update in updates {
        app.show_phone(attached.attachment, update);
    }
    Ok(())
}

impl Screen<Phone> {
    /// The phone's screen at `size`, its first update whole.
    fn phone(app: &App, size: Size) -> io::Result<Self> {
        let full = TerminalOptions {
            viewport: Viewport::Fullscreen,
        };
        let terminal = Terminal::with_options(Guarded::new(Phone::new(size), size), full)?;
        let mut screen = Self::with(terminal, size, size.height, |phone| Phone::new(phone.size));
        screen.show_fullscreen(app, size)?;
        Ok(screen)
    }

    /// Draws the fullscreen view at the phone's size; Ctrl+O having
    /// expanded or collapsed output wraps it again.
    fn draw_phone(&mut self, app: &App) -> io::Result<()> {
        let size = self.terminal.backend().measure()?;
        let rewrite = mem::replace(&mut self.expanded, app.expanded()) != app.expanded();
        self.update_fullscreen(app, size, rewrite)
    }
}

impl Phone {
    const fn new(size: Size) -> Self {
        Self {
            size,
            whole: false,
            cells: Vec::new(),
            cursor: Position::ORIGIN,
            cursor_shown: false,
            sent_cursor: None,
            updates: Vec::new(),
        }
    }
}

impl Backend for Phone {
    type Error = io::Error;

    /// Keeps the cells to draw. A symbol two columns wide covers the next
    /// cell, which ratatui sometimes hands over too, blank, as after an
    /// emoji with a variation selector; that blank is left out, since the
    /// page would draw it over the symbol's second half.
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a BufferCell)>,
    {
        let mut covered = None;
        for (x, y, cell) in content {
            if covered.take() == Some((x, y)) {
                continue;
            }
            let symbol = match cell.symbol() {
                "" => " ",
                symbol => symbol,
            };
            let wide = symbol.cell_width() > 1;
            if wide {
                covered = Some((x.saturating_add(1), y));
            }
            self.cells.push(Cell {
                x,
                y,
                symbol: symbol.to_owned(),
                style: style(cell),
                wide,
            });
        }
        Ok(())
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.cursor_shown = false;
        Ok(())
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.cursor_shown = true;
        Ok(())
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        Ok(self.cursor)
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.cursor = position.into();
        Ok(())
    }

    fn clear(&mut self) -> io::Result<()> {
        self.clear_region(ClearType::All)
    }

    /// Clears the whole screen, so the next update is whole; the
    /// fullscreen view clears nothing less.
    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        if clear_type != ClearType::All {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.whole = true;
        self.cells.clear();
        Ok(())
    }

    fn size(&self) -> io::Result<Size> {
        Ok(self.size)
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        Ok(WindowSize {
            columns_rows: self.size,
            pixels: Size::ZERO,
        })
    }

    /// Makes what was drawn since the last update into the next one; with
    /// nothing drawn and the cursor where it was, there's none.
    fn flush(&mut self) -> io::Result<()> {
        let cursor = self.cursor_shown.then_some((self.cursor.x, self.cursor.y));
        if self.whole || !self.cells.is_empty() || cursor != self.sent_cursor {
            self.updates.push(Update {
                whole: mem::take(&mut self.whole),
                width: self.size.width,
                height: self.size.height,
                cursor,
                cells: mem::take(&mut self.cells),
            });
            self.sent_cursor = cursor;
        }
        Ok(())
    }
}

/// The phone's screen is drawn whole on its own page; what a terminal
/// needs beyond that has nothing to do there, and the clipboard is the
/// phone's.
impl Surface for Phone {
    fn begin_update(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn end_update(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn purge(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn enter_fullscreen(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn leave_fullscreen(&mut self, _line: Option<&str>) -> io::Result<()> {
        Ok(())
    }

    fn copy(&mut self, _text: &str) -> io::Result<Copied> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn paste(&mut self) -> io::Result<String> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// How `cell` is drawn, as the page draws it.
fn style(cell: &BufferCell) -> Style {
    let modifiers = [
        (Modifier::BOLD, BOLD),
        (Modifier::DIM, DIM),
        (Modifier::ITALIC, ITALIC),
        (Modifier::UNDERLINED, UNDERLINED),
        (Modifier::REVERSED, REVERSED),
        (Modifier::CROSSED_OUT, CROSSED_OUT),
    ]
    .into_iter()
    .filter(|&(modifier, _)| cell.modifier.contains(modifier))
    .fold(0, |modifiers, (_, bit)| modifiers | bit);
    Style {
        foreground: color(cell.fg),
        background: color(cell.bg),
        modifiers,
    }
}

/// `color` as the page draws it: the named colors are a terminal's first
/// 16.
const fn color(color: BufferColor) -> Color {
    match color {
        BufferColor::Reset => Color::Default,
        BufferColor::Black => Color::Indexed(0),
        BufferColor::Red => Color::Indexed(1),
        BufferColor::Green => Color::Indexed(2),
        BufferColor::Yellow => Color::Indexed(3),
        BufferColor::Blue => Color::Indexed(4),
        BufferColor::Magenta => Color::Indexed(5),
        BufferColor::Cyan => Color::Indexed(6),
        BufferColor::Gray => Color::Indexed(7),
        BufferColor::DarkGray => Color::Indexed(8),
        BufferColor::LightRed => Color::Indexed(9),
        BufferColor::LightGreen => Color::Indexed(10),
        BufferColor::LightYellow => Color::Indexed(11),
        BufferColor::LightBlue => Color::Indexed(12),
        BufferColor::LightMagenta => Color::Indexed(13),
        BufferColor::LightCyan => Color::Indexed(14),
        BufferColor::White => Color::Indexed(15),
        BufferColor::Indexed(index) => Color::Indexed(index),
        BufferColor::Rgb(red, green, blue) => Color::Rgb(red, green, blue),
    }
}

#[cfg(test)]
mod tests;
