//! Only one plain explicit download destination can receive an outside-Git path check.

use super::command::option_present;

const VALUE_NAMES: [&str; 4] = ["-H", "-A", "--header", "--user-agent"];
const ATTACHED_VALUES: [&str; 4] = ["-H", "-A", "--header=", "--user-agent="];
const LONG_FLAGS: [&str; 6] = [
    "--silent",
    "--show-error",
    "--location",
    "--fail",
    "--quiet",
    "--no-verbose",
];

/// The restricted output form recognized by the built-in download rows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputForm<'a> {
    /// No raw occurrence of a listed output option exists.
    NoOutput,
    /// Output is present but its single plain destination cannot be established.
    Unsupported,
    /// A literal destination still requiring the invocation's native outside-Git checks.
    Path(&'a str),
}

/// Selects a single `-o PATH`/`-oPATH` destination without interpreting download semantics.
///
/// Raw output occurrences remain visible even as neutral values or after `--`. Unknown
/// options, ambiguous outputs and substitutions refuse an output-bearing form. Neutral
/// values consume one word; URL tokens need no scheme but must be nonempty and non-option.
#[must_use]
pub fn floor_output(words: &[String]) -> OutputForm<'_> {
    if words.iter().any(|word| option_present(word, "-O")) {
        return OutputForm::Unsupported;
    }
    match words
        .iter()
        .filter(|word| option_present(word, "-o"))
        .count()
    {
        0 => return OutputForm::NoOutput,
        1 => {}
        _ => return OutputForm::Unsupported,
    }
    let mut remaining = words.iter();
    let mut output = None;
    let mut has_url = false;
    while let Some(word) = remaining.next() {
        if word == "-o" {
            let Some(path) = remaining.next() else {
                return OutputForm::Unsupported;
            };
            output = Some(path.as_str());
        } else if let Some(path) = word.strip_prefix("-o") {
            output = Some(path);
        } else if VALUE_NAMES.contains(&word.as_str()) {
            if remaining.next().is_none() {
                return OutputForm::Unsupported;
            }
        } else if !ATTACHED_VALUES
            .iter()
            .any(|prefix| word.starts_with(*prefix))
            && !neutral_flags(word)
        {
            if word.is_empty() || word.starts_with('-') || word.contains(['{', '[']) {
                return OutputForm::Unsupported;
            }
            has_url = true;
        }
    }
    match output {
        Some(path) if has_url && !path.contains(['#', '{', '[']) => OutputForm::Path(path),
        _ => OutputForm::Unsupported,
    }
}

fn neutral_flags(word: &str) -> bool {
    LONG_FLAGS.contains(&word)
        || word.strip_prefix('-').is_some_and(|tail| {
            !tail.is_empty()
                && tail
                    .chars()
                    .all(|letter| matches!(letter, 's' | 'S' | 'L' | 'f' | 'q'))
        })
}

#[cfg(test)]
mod tests;
