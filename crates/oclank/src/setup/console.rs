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
    /// shown as it is typed. `line` is the prompt with its line ending,
    /// which is written after the answer, and nothing else is written.
    ///
    /// # Errors
    ///
    /// Returns the error reading it met.
    fn ask_secret(&mut self, line: &str) -> io::Result<Option<String>>;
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

    fn ask_secret(&mut self, line: &str) -> io::Result<Option<String>> {
        let (prompt, ending) = around_answer(line);
        let answer = if io::stdin().is_terminal() {
            {
                let mut out = io::stdout().lock();
                out.write_all(prompt.as_bytes())?;
                out.flush()?;
            }
            // The library writes nothing of its own: its line feed after the
            // answer would fall outside the screened line.
            let quiet = rpassword::ConfigBuilder::new().output_discard().build();
            Some(rpassword::read_password_with_config(quiet)?)
        } else {
            self.ask(prompt)?
        };
        io::stdout().lock().write_all(ending.as_bytes())?;
        Ok(answer)
    }
}

/// `line` split into what is written before the answer and the line ending
/// written after it.
fn around_answer(line: &str) -> (&str, &str) {
    line.strip_suffix('\n')
        .map_or((line, ""), |prompt| (prompt, "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_prompt_is_written_as_the_screened_line_and_nothing_more() {
        for line in ["Key: \n", "[!]\n", "no ending"] {
            let (prompt, ending) = around_answer(line);
            assert_eq!(format!("{prompt}{ending}"), line);
        }
        assert_eq!(around_answer("Key: \n"), ("Key: ", "\n"));
    }
}
