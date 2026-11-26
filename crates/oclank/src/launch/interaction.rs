//! What startup asks or tells on the terminal before the session starts:
//! the one-time folder trust question, and what is wrong with a rules file.

use std::io::{self, Write};
use std::path::Path;

use oclank_core::redact::Redactor;
use tokio_util::sync::CancellationToken;

/// Whether startup can ask: a headless run never reads input as an answer.
#[derive(Clone, Copy)]
pub(crate) enum Interaction<'a> {
    /// At a terminal, until `quit` says a signal asked the process to end.
    Terminal {
        quit: &'a CancellationToken,
    },
    Headless,
}

/// Asks on the terminal whether you trust the files in `folder`, and
/// returns whether the session may start, which it may not once `quit` is
/// cancelled.
pub(super) fn trust(folder: &Path, quit: &CancellationToken) -> io::Result<bool> {
    oclank_tui::ask_trust(&folder.display().to_string(), &|| quit.is_cancelled())
}

/// Shows each problem with a rules file, which makes every command ask.
pub(super) fn problems(problems: &[String], redactor: &Redactor) -> io::Result<()> {
    let mut out = io::stderr().lock();
    for problem in problems {
        writeln!(
            out,
            "oclank: {}; every command asks until it is fixed",
            escaped(&redactor.redact(problem))
        )?;
    }
    Ok(())
}

/// Says on standard error what is left out of the session, such as a
/// skill, an agent or a tool an agent names, and why.
pub(super) fn left_out(skipped: &[String], redactor: &Redactor) -> io::Result<()> {
    let mut out = io::stderr().lock();
    for problem in skipped {
        writeln!(out, "oclank: {}", escaped(&redactor.redact(problem)))?;
    }
    Ok(())
}

/// Says on standard error that the repository around the workspace could
/// not be read for `reason`, so the session works without one.
pub(super) fn unreadable_git(reason: &str, redactor: &Redactor) -> io::Result<()> {
    writeln!(
        io::stderr().lock(),
        "oclank: the repository here cannot be read ({}); working without it",
        escaped(&redactor.redact(reason))
    )
}

/// `text` with every control character written as its escape, so a file's
/// contents cannot move the cursor or change the terminal.
fn escaped(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let shown: Vec<char> = if c.is_control() {
                c.escape_unicode().collect()
            } else {
                vec![c]
            };
            shown
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_in_what_startup_shows_are_escaped() {
        assert_eq!(escaped("a\u{1b}[2Jb"), "a\\u{1b}[2Jb");
    }
}
