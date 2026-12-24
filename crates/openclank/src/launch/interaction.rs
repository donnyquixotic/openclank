//! What startup asks or tells on the terminal before the session starts:
//! the one-time folder trust question, and what the session goes without.

use std::io::{self, Write};
use std::path::Path;

use openclank_core::redact::Redactor;
use openclank_tui::Restore;
use tokio_util::sync::CancellationToken;

/// Asks on the terminal whether you trust the files in `folder`, saying
/// `sandbox` when set, on the view `kept` holds up, if any, and returns the
/// view when the session may start, which it may not once `quit` is
/// cancelled.
pub(super) fn trust(
    folder: &Path,
    sandbox: Option<&str>,
    kept: Option<Restore>,
    quit: &CancellationToken,
) -> io::Result<Option<Restore>> {
    openclank_tui::ask_trust(folder, sandbox, kept, &|| quit.is_cancelled())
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

/// Says what is left out of the session, such as a skill, an agent, a tool
/// an agent names or an MCP server, and why, and which skill replaces a
/// built-in one.
pub(crate) fn left_out(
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

/// `text` with every character a terminal acts on written as its escape, so
/// a file's contents cannot move the cursor, reorder or change the terminal.
pub(super) fn escaped(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let shown: Vec<char> = if openclank_tui::is_hidden(c) {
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
