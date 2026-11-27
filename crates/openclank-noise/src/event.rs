//! What the page tells the session on the channel, led by a byte for its
//! kind as the session's messages are: its size, the keys of its key row,
//! a scroll, a tap, and a prompt from its text box. A key, which could
//! answer a question, names the last update the page drew whole, so the
//! session can tell whether the question was on the phone's screen.

/// A message's first byte when it's a resize.
const RESIZE: u8 = 0;
/// When it's a key.
const KEY: u8 = 1;
/// When it's a scroll.
const SCROLL: u8 = 2;
/// When it's a tap.
const TAP: u8 = 3;
/// When it's a prompt.
const PROMPT: u8 = 4;

/// Shift held, in [`Key::modifiers`].
pub const SHIFT: u8 = 1;
/// Control held.
pub const CONTROL: u8 = 2;
/// Alt held.
pub const ALT: u8 = 4;

/// Something that happened on the phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The page's screen is `width` columns by `height` rows, as when it
    /// has just connected.
    Resize { width: u16, height: u16 },
    /// A key pressed, after the page drew a message saying update `seen`.
    Key { key: Key, seen: u64 },
    /// The screen scrolled one notch, as a mouse wheel does.
    Scroll { down: bool },
    /// A tap on the cell at `x`, `y`.
    Tap { x: u16, y: u16 },
    /// The text box's text, sent as a prompt; the session says when it has
    /// taken prompt `number`.
    Prompt { number: u64, text: String },
}

/// A key, with the modifiers held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub code: Code,
    /// [`SHIFT`], [`CONTROL`] and [`ALT`], combined.
    pub modifiers: u8,
}

/// Which key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Char(char),
    Enter,
    Esc,
    Tab,
    BackTab,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
}

/// Bytes that aren't an event.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the page sent what isn't an event")]
pub struct NotAnEvent;

impl Event {
    /// The bytes sent.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Self::Resize { width, height } => {
                [&[RESIZE][..], &width.to_le_bytes(), &height.to_le_bytes()].concat()
            }
            Self::Key { key, seen } => {
                let code = match key.code {
                    Code::Char(char) => [&[0][..], &u32::from(char).to_le_bytes()].concat(),
                    named => vec![byte(named)],
                };
                [&[KEY][..], &code, &[key.modifiers], &seen.to_le_bytes()].concat()
            }
            Self::Scroll { down } => vec![SCROLL, u8::from(*down)],
            Self::Tap { x, y } => [&[TAP][..], &x.to_le_bytes(), &y.to_le_bytes()].concat(),
            Self::Prompt { number, text } => {
                [&[PROMPT][..], &number.to_le_bytes(), text.as_bytes()].concat()
            }
        }
    }

    /// The event `bytes` are.
    ///
    /// # Errors
    ///
    /// Returns [`NotAnEvent`] for bytes that aren't one.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NotAnEvent> {
        let (kind, rest) = bytes.split_first().ok_or(NotAnEvent)?;
        match (*kind, rest) {
            (RESIZE, &[w0, w1, h0, h1]) => Ok(Self::Resize {
                width: u16::from_le_bytes([w0, w1]),
                height: u16::from_le_bytes([h0, h1]),
            }),
            (KEY, [0, rest @ ..]) => {
                let (char, rest) = rest.split_first_chunk::<4>().ok_or(NotAnEvent)?;
                let char = char::from_u32(u32::from_le_bytes(*char)).ok_or(NotAnEvent)?;
                key(Code::Char(char), rest)
            }
            (KEY, [byte, rest @ ..]) => key(named(*byte).ok_or(NotAnEvent)?, rest),
            (SCROLL, &[down @ (0 | 1)]) => Ok(Self::Scroll { down: down == 1 }),
            (TAP, &[x0, x1, y0, y1]) => Ok(Self::Tap {
                x: u16::from_le_bytes([x0, x1]),
                y: u16::from_le_bytes([y0, y1]),
            }),
            (PROMPT, rest) => {
                let (number, text) = rest.split_first_chunk::<8>().ok_or(NotAnEvent)?;
                Ok(Self::Prompt {
                    number: u64::from_le_bytes(*number),
                    text: std::str::from_utf8(text)
                        .map_err(|_| NotAnEvent)?
                        .to_owned(),
                })
            }
            _ => Err(NotAnEvent),
        }
    }
}

/// The byte that says `code` on the wire; a character's is 0, followed by
/// the character.
const fn byte(code: Code) -> u8 {
    match code {
        Code::Char(_) => 0,
        Code::Enter => 1,
        Code::Esc => 2,
        Code::Tab => 3,
        Code::BackTab => 4,
        Code::Backspace => 5,
        Code::Delete => 6,
        Code::Up => 7,
        Code::Down => 8,
        Code::Left => 9,
        Code::Right => 10,
        Code::Home => 11,
        Code::End => 12,
        Code::PageUp => 13,
        Code::PageDown => 14,
    }
}

/// The key other than a character that `byte` says.
const fn named(byte: u8) -> Option<Code> {
    Some(match byte {
        1 => Code::Enter,
        2 => Code::Esc,
        3 => Code::Tab,
        4 => Code::BackTab,
        5 => Code::Backspace,
        6 => Code::Delete,
        7 => Code::Up,
        8 => Code::Down,
        9 => Code::Left,
        10 => Code::Right,
        11 => Code::Home,
        12 => Code::End,
        13 => Code::PageUp,
        14 => Code::PageDown,
        _ => return None,
    })
}

/// The key event with `code` whose modifiers and update seen are `rest`.
fn key(code: Code, rest: &[u8]) -> Result<Event, NotAnEvent> {
    match rest {
        [modifiers, seen @ ..] => Ok(Event::Key {
            key: Key {
                code,
                modifiers: *modifiers,
            },
            seen: u64::from_le_bytes(seen.try_into().map_err(|_| NotAnEvent)?),
        }),
        [] => Err(NotAnEvent),
    }
}

#[cfg(test)]
mod tests;
