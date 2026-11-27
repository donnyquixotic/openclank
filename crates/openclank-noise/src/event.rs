//! What the page tells the session on the channel, led by a byte for its
//! kind as the session's messages are: its size, the keys of its key row,
//! a scroll, a tap, and a prompt from its text box. A key, which could
//! answer a question, names the last update the page drew, so the session
//! can tell whether the question was on the phone's screen.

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
    /// A key pressed, after the page drew update `seen`.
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

/// The codes after [`Code::Char`], in the order their bytes number them.
const NAMED: [Code; 14] = [
    Code::Enter,
    Code::Esc,
    Code::Tab,
    Code::BackTab,
    Code::Backspace,
    Code::Delete,
    Code::Up,
    Code::Down,
    Code::Left,
    Code::Right,
    Code::Home,
    Code::End,
    Code::PageUp,
    Code::PageDown,
];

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
                    // Every code but a character is named.
                    named => vec![
                        NAMED
                            .iter()
                            .zip(1..)
                            .find_map(|(&code, byte)| (code == named).then_some(byte))
                            .unwrap_or_default(),
                    ],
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
            (KEY, [byte, rest @ ..]) => {
                let code = NAMED.get(usize::from(*byte - 1)).ok_or(NotAnEvent)?;
                key(*code, rest)
            }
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
