//! Conservative deny comparisons expand literal argument words without an option grammar.

use std::borrow::Cow;

/// Produces the original word, its first equals split, and possible short-option comparisons.
///
/// A single-dash word longer than two bytes also contributes each `-c` and the suffix after
/// its first option character. Comparisons retain empty values and may repeat. Every word
/// is independent, including words after `--`; the original argument remains unchanged.
pub fn candidate_words(word: &str) -> impl Iterator<Item = Cow<'_, str>> {
    let short = word
        .strip_prefix('-')
        .filter(|tail| !tail.starts_with('-') && word.len() > 2);
    std::iter::once(Cow::Borrowed(word))
        .chain(
            word.split_once('=')
                .into_iter()
                .flat_map(|(name, value)| [Cow::Borrowed(name), Cow::Borrowed(value)]),
        )
        .chain(
            short
                .into_iter()
                .flat_map(str::chars)
                .map(|character| Cow::Owned(format!("-{character}"))),
        )
        .chain(short.map(|tail| {
            Cow::Borrowed(
                tail.char_indices()
                    .nth(1)
                    .map_or("", |(index, _)| &tail[index..]),
            )
        }))
}

#[cfg(test)]
mod tests;
