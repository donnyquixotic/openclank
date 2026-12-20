//! Questions asked at the terminal between two sessions, in raw mode, so
//! Ctrl+C, Ctrl+D and Esc end the input as keys, never as an interrupt.

use std::io::{self, Write};
use std::time::Duration;

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::crossterm::terminal;

use super::activity;

/// How often the questions look whether the process was asked to end.
const TICK: Duration = Duration::from_millis(50);

/// The terminal in raw mode until dropped, asking one question at a time.
pub struct Questions<'a> {
    /// Whether the process was asked to end, which ends the input.
    stopped: &'a dyn Fn() -> bool,
}

impl<'a> Questions<'a> {
    /// Puts the terminal in raw mode for questions that `stopped` ends.
    ///
    /// # Errors
    ///
    /// Returns the terminal's refusal of raw mode.
    pub fn open(stopped: &'a dyn Fn() -> bool) -> io::Result<Self> {
        activity::run(terminal::enable_raw_mode).unwrap_or(Ok(()))?;
        Ok(Self { stopped })
    }

    /// Writes `text`, starting a new line at each line feed.
    ///
    /// # Errors
    ///
    /// Returns the failure to write it.
    pub fn say(&mut self, text: &str) -> io::Result<()> {
        let mut out = io::stdout().lock();
        out.write_all(text.replace('\n', "\r\n").as_bytes())?;
        out.flush()
    }

    /// Shows `prompt` and returns the line typed or pasted after it, echoed
    /// when `shown`; `None` once Ctrl+C, Ctrl+D or Esc ends the input or the
    /// process is asked to end. A line not shown isn't ended either.
    ///
    /// # Errors
    ///
    /// Returns the failure to read the keys or to write.
    pub fn ask(&mut self, prompt: &str, shown: bool) -> io::Result<Option<String>> {
        self.say(prompt)?;
        let mut answer = String::new();
        while !(self.stopped)() {
            if !event::poll(TICK)? {
                continue;
            }
            let key = match event::read()? {
                Event::Key(key) => key,
                Event::Paste(text) => {
                    answer.push_str(&text);
                    if shown {
                        self.say(&text)?;
                    }
                    continue;
                }
                _ => continue,
            };
            // Windows reports AltGr, which types a character, as both.
            let control = key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT);
            match key.code {
                _ if key.kind == KeyEventKind::Release => {}
                KeyCode::Enter => {
                    if shown {
                        self.say("\n")?;
                    }
                    return Ok(Some(answer));
                }
                KeyCode::Esc => break,
                KeyCode::Char('c' | 'd') if control => break,
                KeyCode::Backspace => {
                    if answer.pop().is_some() && shown {
                        self.say("\u{8} \u{8}")?;
                    }
                }
                KeyCode::Char(typed) if !control => {
                    answer.push(typed);
                    if shown {
                        self.say(typed.encode_utf8(&mut [0; 4]))?;
                    }
                }
                _ => {}
            }
        }
        self.say("\n")?;
        Ok(None)
    }
}

impl Drop for Questions<'_> {
    fn drop(&mut self) {
        // Best effort: nothing is left to report a failure to.
        let _ = activity::run(terminal::disable_raw_mode);
    }
}
