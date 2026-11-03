//! Where setup talks to the user: the terminal, or a script in tests.

use std::io::{self, BufRead, IsTerminal, Write};

/// A conversation, one prompt and one answer at a time.
pub(crate) trait Console {
    /// Shows `line`, which ends with its own line feed and is written
    /// exactly as given.
    ///
    /// # Errors
    ///
    /// Returns the error writing it met.
    fn say(&mut self, line: &str) -> io::Result<()>;

    /// The answer to `prompt`, without its line ending; `None` when the
    /// input ended.
    ///
    /// # Errors
    ///
    /// Returns the error reading it met.
    fn ask(&mut self, prompt: &str) -> io::Result<Option<String>>;

    /// As [`Console::ask`], for an answer that may be a key, which is not
    /// shown as it is typed.
    ///
    /// # Errors
    ///
    /// Returns the error reading it met.
    fn ask_secret(&mut self, prompt: &str) -> io::Result<Option<String>>;
}

/// The process's own terminal: standard output, and standard input, or the
/// terminal itself for a secret when standard input is one.
pub(crate) struct Terminal;

impl Console for Terminal {
    fn say(&mut self, line: &str) -> io::Result<()> {
        io::stdout().lock().write_all(line.as_bytes())
    }

    fn ask(&mut self, prompt: &str) -> io::Result<Option<String>> {
        {
            let mut out = io::stdout().lock();
            out.write_all(prompt.as_bytes())?;
            out.flush()?;
        }
        let mut line = String::new();
        if io::stdin().lock().read_line(&mut line)? == 0 {
            return Ok(None);
        }
        line.truncate(line.trim_end_matches(['\r', '\n']).len());
        Ok(Some(line))
    }

    fn ask_secret(&mut self, prompt: &str) -> io::Result<Option<String>> {
        if io::stdin().is_terminal() {
            rpassword::prompt_password(prompt).map(Some)
        } else {
            self.ask(prompt)
        }
    }
}
