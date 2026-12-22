//! What startup asks or tells on the terminal before the session starts:
//! the one-time folder trust question, and what is wrong with a rules file.

use std::io::{self, Write};
use std::path::Path;

use openclank_core::redact::Redactor;
use tokio_util::sync::CancellationToken;

/// Asks on the terminal whether you trust the files in `folder`, saying
/// `sandbox` when set, and returns whether the session may start, which it
/// may not once `quit` is cancelled.
pub(super) fn trust(
    folder: &Path,
    sandbox: Option<&str>,
    quit: &CancellationToken,
) -> io::Result<bool> {
    openclank_tui::ask_trust(&folder.display().to_string(), sandbox, &|| {
        quit.is_cancelled()
    })
}

/// Adds `line` to what is `kept` for the session to show, or else writes it
/// to standard error.
pub(crate) fn say(line: String, kept: &mut Option<Vec<String>>) -> io::Result<()> {
    if let Some(kept) = kept {
        kept.push(line);
        return Ok(());
    }
    writeln!(io::stderr().lock(), "openclank: {line}")
}

/// Says each problem with a rules file, which makes every command ask.
pub(super) fn problems(
    problems: &[String],
    redactor: &Redactor,
    kept: &mut Option<Vec<String>>,
) -> io::Result<()> {
    problems.iter().try_for_each(|problem| {
        let problem = escaped(&redactor.redact(problem));
        let line = format!("{problem}; every command asks until it is fixed");
        say(line, kept)
    })
}

/// Says what is left out of the session, such as a
/// skill, an agent or a tool an agent names, and why, and which skill
/// replaces a built-in one.
pub(super) fn left_out(
    skipped: &[String],
    redactor: &Redactor,
    kept: &mut Option<Vec<String>>,
) -> io::Result<()> {
    skipped
        .iter()
        .try_for_each(|problem| say(escaped(&redactor.redact(problem)), kept))
}

/// Says that the repository around the workspace could not be read for
/// `reason`, so the session works without one.
pub(super) fn unreadable_git(
    reason: &str,
    redactor: &Redactor,
    kept: &mut Option<Vec<String>>,
) -> io::Result<()> {
    let reason = escaped(&redactor.redact(reason));
    let line = format!("the repository here cannot be read ({reason}); working without it");
    say(line, kept)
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
