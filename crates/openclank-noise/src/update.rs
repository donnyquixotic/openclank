//! What the session sends the page: the phone's screen, as updates of its
//! cells, whole when the phone attaches or its size changes and the cells
//! that changed after that, its word that it took a prompt, and its word
//! that it's ending the phone's connection. Each message on the channel is
//! led by a byte for its kind; the hello's version covers the format.

use crate::LONGEST_TEXT;

/// Bold text, in [`Style::modifiers`].
pub const BOLD: u8 = 1;
/// Dim text.
pub const DIM: u8 = 2;
/// Italic text.
pub const ITALIC: u8 = 4;
/// Underlined text.
pub const UNDERLINED: u8 = 8;
/// Foreground and background swapped.
pub const REVERSED: u8 = 16;
/// Struck-through text.
pub const CROSSED_OUT: u8 = 32;

/// A message's first byte when it's an update.
const UPDATE: u8 = 0;

/// When it says a prompt was taken.
const TAKEN: u8 = 1;

/// When it says the session is ending the phone's connection.
const CLOSING: u8 = 2;

/// The longest symbol a cell carries, in bytes; a longer one is sent as
/// [`REPLACED`].
const LONGEST_SYMBOL: usize = 255;

/// What a cell whose symbol is too long shows instead.
const REPLACED: &str = "\u{FFFD}";

/// The most bytes a run's header takes: its row and column, two colors,
/// modifiers, width and count.
const RUN_HEADER: usize = 2 + 2 + 4 + 4 + 1 + 1 + 2;

/// A color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    /// The page's own.
    #[default]
    Default,
    /// One of a terminal's 256, the first 16 its named colors.
    Indexed(u8),
    /// Red, green and blue.
    Rgb(u8, u8, u8),
}

/// How a cell is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub foreground: Color,
    pub background: Color,
    /// [`BOLD`], [`DIM`], [`ITALIC`], [`UNDERLINED`], [`REVERSED`] and
    /// [`CROSSED_OUT`], combined.
    pub modifiers: u8,
}

/// One cell to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub x: u16,
    pub y: u16,
    pub symbol: String,
    pub style: Style,
    /// Whether the symbol takes this column and the next.
    pub wide: bool,
}

/// The phone's screen: the whole of it, or the cells that changed since
/// the last update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    /// Its place among the updates sent to this connection of the phone,
    /// from 1. On the wire, each message says the number of the last update
    /// it completes: the last message of an update says its own, and those
    /// before it the one before. The page's keys name the number of the
    /// last message it drew, so they never name an update it drew in part.
    pub number: u64,
    /// Whether the screen is blank before these cells are drawn.
    pub whole: bool,
    pub width: u16,
    pub height: u16,
    /// Where the cursor shows, if it does.
    pub cursor: Option<(u16, u16)>,
    /// In the order drawn.
    pub cells: Vec<Cell>,
}

/// Bytes that aren't the message expected from the session.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the session sent what can't be read")]
pub struct NotFromTheSession;

/// The session's word that it took the page's prompt with this number, so
/// the page clears its text box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Taken(pub u64);

impl Taken {
    /// The bytes sent.
    #[must_use]
    pub fn to_bytes(self) -> Vec<u8> {
        [&[TAKEN][..], &self.0.to_le_bytes()].concat()
    }

    /// The word `bytes` are.
    ///
    /// # Errors
    ///
    /// Returns [`NotFromTheSession`] for bytes that aren't one.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NotFromTheSession> {
        match bytes.split_first() {
            Some((&TAKEN, number)) => number
                .try_into()
                .map(|number| Self(u64::from_le_bytes(number)))
                .map_err(|_| NotFromTheSession),
            _ => Err(NotFromTheSession),
        }
    }
}

/// The session's word that it's ending the phone's connection, and why,
/// so the page says so at once rather than when it next hears nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    /// Remote was turned off at the computer.
    TurnedOff,
    /// The phone was forgotten, so it isn't paired any more.
    Forgotten,
}

impl Closing {
    /// The bytes sent.
    #[must_use]
    pub const fn to_bytes(self) -> [u8; 2] {
        match self {
            Self::TurnedOff => [CLOSING, 0],
            Self::Forgotten => [CLOSING, 1],
        }
    }

    /// The word `bytes` are.
    ///
    /// # Errors
    ///
    /// Returns [`NotFromTheSession`] for bytes that aren't one.
    pub const fn from_bytes(bytes: &[u8]) -> Result<Self, NotFromTheSession> {
        match bytes {
            [CLOSING, 0] => Ok(Self::TurnedOff),
            [CLOSING, 1] => Ok(Self::Forgotten),
            _ => Err(NotFromTheSession),
        }
    }
}

/// The run being written, which a cell that continues it joins.
struct Run {
    /// Where its count is in the message.
    at: usize,
    count: u16,
    y: u16,
    /// The column a cell continuing it starts at.
    next: u16,
    style: Style,
    wide: bool,
}

impl Update {
    /// The messages that carry it, each at most [`LONGEST_TEXT`] bytes: one,
    /// unless it's longer, when those after the first carry the rest as
    /// changes and only the last says its number.
    #[must_use]
    pub fn to_messages(&self) -> Vec<Vec<u8>> {
        let mut messages = Vec::new();
        let mut message = self.header(self.whole);
        let mut run: Option<Run> = None;
        for cell in &self.cells {
            let symbol = if cell.symbol.len() > LONGEST_SYMBOL {
                REPLACED
            } else {
                &cell.symbol
            };
            let continued = run.as_mut().filter(|run| run.continues(cell));
            let needed = 1 + symbol.len() + continued.as_ref().map_or(RUN_HEADER, |_| 0);
            let run = match continued {
                Some(run) if message.len() + needed <= LONGEST_TEXT => run,
                _ => {
                    if message.len() + needed > LONGEST_TEXT {
                        messages.push(std::mem::replace(&mut message, self.header(false)));
                    }
                    run.insert(start(&mut message, cell))
                }
            };
            run.count += 1;
            message[run.at..run.at + 2].copy_from_slice(&run.count.to_le_bytes());
            run.next = cell.x.saturating_add(if cell.wide { 2 } else { 1 });
            #[expect(clippy::cast_possible_truncation, reason = "at most LONGEST_SYMBOL")]
            message.push(symbol.len() as u8);
            message.extend_from_slice(symbol.as_bytes());
        }
        messages.push(message);
        let before = self.number.saturating_sub(1).to_le_bytes();
        if let Some((_, parts)) = messages.split_last_mut() {
            for part in parts {
                part[1..9].copy_from_slice(&before);
            }
        }
        messages
    }

    /// A message's first bytes, before its runs.
    fn header(&self, whole: bool) -> Vec<u8> {
        let mut header = vec![UPDATE];
        header.extend_from_slice(&self.number.to_le_bytes());
        header.push(u8::from(whole));
        header.extend_from_slice(&self.width.to_le_bytes());
        header.extend_from_slice(&self.height.to_le_bytes());
        match self.cursor {
            None => header.push(0),
            Some((x, y)) => {
                header.push(1);
                header.extend_from_slice(&x.to_le_bytes());
                header.extend_from_slice(&y.to_le_bytes());
            }
        }
        header
    }

    /// The update one message holds.
    ///
    /// # Errors
    ///
    /// Returns [`NotFromTheSession`] for bytes that aren't one; nothing of them
    /// is drawn.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NotFromTheSession> {
        let mut reader = Reader(bytes);
        if reader.byte()? != UPDATE {
            return Err(NotFromTheSession);
        }
        let number = u64::from_le_bytes(reader.take(8)?.try_into().map_err(|_| NotFromTheSession)?);
        let whole = reader.flag()?;
        let width = reader.number()?;
        let height = reader.number()?;
        let cursor = if reader.flag()? {
            Some((reader.number()?, reader.number()?))
        } else {
            None
        };
        let mut cells = Vec::new();
        while !reader.0.is_empty() {
            let y = reader.number()?;
            let mut x = reader.number()?;
            let style = Style {
                foreground: reader.color()?,
                background: reader.color()?,
                modifiers: reader.byte()?,
            };
            let wide = reader.flag()?;
            for _ in 0..reader.number()? {
                let length = usize::from(reader.byte()?);
                let symbol =
                    std::str::from_utf8(reader.take(length)?).map_err(|_| NotFromTheSession)?;
                cells.push(Cell {
                    x,
                    y,
                    symbol: symbol.to_owned(),
                    style,
                    wide,
                });
                x = x.saturating_add(if wide { 2 } else { 1 });
            }
        }
        Ok(Self {
            number,
            whole,
            width,
            height,
            cursor,
            cells,
        })
    }
}

/// Writes the header of a run starting with `cell` to `message`, with a
/// count of none yet.
fn start(message: &mut Vec<u8>, cell: &Cell) -> Run {
    message.extend_from_slice(&cell.y.to_le_bytes());
    message.extend_from_slice(&cell.x.to_le_bytes());
    color(message, cell.style.foreground);
    color(message, cell.style.background);
    message.push(cell.style.modifiers);
    message.push(u8::from(cell.wide));
    let at = message.len();
    message.extend_from_slice(&0_u16.to_le_bytes());
    Run {
        at,
        count: 0,
        y: cell.y,
        next: cell.x,
        style: cell.style,
        wide: cell.wide,
    }
}

impl Run {
    /// Whether `cell` continues it: the next column of its row, drawn the
    /// same way.
    fn continues(&self, cell: &Cell) -> bool {
        self.y == cell.y
            && self.next == cell.x
            && self.style == cell.style
            && self.wide == cell.wide
    }
}

fn color(message: &mut Vec<u8>, color: Color) {
    match color {
        Color::Default => message.push(0),
        Color::Indexed(index) => message.extend_from_slice(&[1, index]),
        Color::Rgb(red, green, blue) => message.extend_from_slice(&[2, red, green, blue]),
    }
}

/// The bytes of a message not yet read.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], NotFromTheSession> {
        let (taken, rest) = self.0.split_at_checked(length).ok_or(NotFromTheSession)?;
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8, NotFromTheSession> {
        self.take(1).map(|taken| taken[0])
    }

    fn flag(&mut self) -> Result<bool, NotFromTheSession> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(NotFromTheSession),
        }
    }

    fn number(&mut self) -> Result<u16, NotFromTheSession> {
        self.take(2)
            .map(|taken| u16::from_le_bytes([taken[0], taken[1]]))
    }

    fn color(&mut self) -> Result<Color, NotFromTheSession> {
        match self.byte()? {
            0 => Ok(Color::Default),
            1 => Ok(Color::Indexed(self.byte()?)),
            2 => Ok(Color::Rgb(self.byte()?, self.byte()?, self.byte()?)),
            _ => Err(NotFromTheSession),
        }
    }
}

#[cfg(test)]
mod tests;
