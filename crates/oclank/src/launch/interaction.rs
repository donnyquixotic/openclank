//! What startup asks or tells on the terminal before the session starts:
//! the one-time folder trust question, and what is wrong with a rules file.

use std::io::{self, BufRead, Write};
use std::path::Path;

use oclank_core::redact::Redactor;

/// Whether startup can ask: a headless run never reads input as an answer.
#[derive(Clone, Copy)]
pub(crate) enum Interaction {
    Terminal,
    Headless,
}

/// Asks on the terminal whether you trust the files in `folder`, and
/// returns whether the session may start.
pub(super) fn trust(folder: &Path) -> io::Result<bool> {
    ask_trust(&mut io::stdin().lock(), &mut io::stderr().lock(), folder)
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

fn ask_trust(input: &mut impl BufRead, out: &mut impl Write, folder: &Path) -> io::Result<bool> {
    write!(
        out,
        "Do you trust the files in {}?\nOpenClank reads them and runs the commands you allow; Git's own configuration there can run programs too.\nTrust this folder? [y/N] ",
        escaped(&folder.display().to_string())
    )?;
    out.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let answer = line.trim();
    Ok(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(input: &str) -> (bool, String) {
        let mut out = Vec::new();
        let trusted = ask_trust(&mut input.as_bytes(), &mut out, Path::new("/work/repo")).unwrap();
        (trusted, String::from_utf8(out).unwrap())
    }

    #[test]
    fn only_yes_trusts_the_folder() {
        for (input, expected) in [
            ("y\n", true),
            ("YES\n", true),
            ("n\n", false),
            ("\n", false),
            ("", false),
        ] {
            assert_eq!(answered(input).0, expected, "{input:?}");
        }
        assert!(
            answered("y\n")
                .1
                .starts_with("Do you trust the files in /work/repo?")
        );
    }

    #[test]
    fn control_characters_in_what_startup_shows_are_escaped() {
        assert_eq!(escaped("a\u{1b}[2Jb"), "a\\u{1b}[2Jb");
        let mut out = Vec::new();
        ask_trust(&mut &b"n\n"[..], &mut out, Path::new("/work/\u{1b}]0;x")).unwrap();
        let shown = String::from_utf8(out).unwrap();
        assert!(!shown.contains('\u{1b}'), "{shown:?}");
    }
}
