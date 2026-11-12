//! Native path preparation extracts literal candidates and resolves metadata without retaining objects.

mod native;

/// The three independent nonempty path substrings; no program-option grammar applies.
fn path_candidates(word: &str) -> impl Iterator<Item = &str> {
    let after_second = word.char_indices().nth(2).map(|(index, _)| &word[index..]);
    [
        Some(word),
        word.split_once('=').map(|(_, value)| value),
        after_second,
    ]
    .into_iter()
    .flatten()
    .filter(|candidate| !candidate.is_empty())
}

#[cfg(test)]
mod tests;
