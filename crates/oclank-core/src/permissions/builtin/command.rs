//! The code-owned floor matches literal words and invocation-bound prepared path facts.

use super::catalog::{Atom, FLOOR};
use super::output::{OutputForm, floor_output};

/// Aggregate root-target evidence for every original tail word.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RootTargets {
    /// Every word was checked: neither lexical nor resolved root; not-found is negative.
    NoRoot,
    /// A root was found, preparation is missing, or resolution failed other than not-found.
    RootOrUnavailable,
}

/// Trusted prepared inputs belonging to this invocation, working directory and Git locations.
#[derive(Clone, Copy, Debug)]
pub struct FloorPathFacts<'a> {
    /// Used only by the recursive chmod/chown rows.
    pub root_targets: RootTargets,
    /// Exact output-path text checked outside every recorded/canonical Git location,
    /// both lexically and fully resolved. Missing or mismatched evidence cannot suppress a deny.
    pub output_outside_git: Option<&'a str>,
}

/// A match in the fixed code-owned catalog, never an execution permission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FloorHit(usize);

impl FloorHit {
    /// The zero-based position in [`super::deny_floor`].
    #[must_use]
    pub const fn index(self) -> usize {
        self.0
    }

    /// The stable ID used by the catalog's snapshot.
    #[must_use]
    pub const fn id(self) -> &'static str {
        FLOOR[self.0].id
    }
}

/// Finds the first built-in denial using native final program components and unchanged tail words.
///
/// `names` contains the final components of `argv[0]`, lookup and canonical paths. Prepared
/// facts must belong to these words and their actual working directory/Git locations.
/// Unavailable facts satisfy only the applicable path atom. `None` never grants permission.
#[must_use]
pub fn floor_denial(
    names: [&str; 3],
    words: &[String],
    paths: FloorPathFacts<'_>,
) -> Option<FloorHit> {
    FLOOR
        .iter()
        .position(|row| {
            names.contains(&row.program) && row.atoms.iter().all(|atom| holds(atom, words, paths))
        })
        .map(FloorHit)
}

fn holds(atom: &Atom, words: &[String], paths: FloorPathFacts<'_>) -> bool {
    match atom {
        Atom::Operands(expected) => {
            let mut remaining = words.iter();
            expected
                .iter()
                .all(|expected| remaining.any(|word| word == expected))
        }
        Atom::Present(names) => names
            .iter()
            .any(|name| words.iter().any(|word| option_present(word, name))),
        Atom::Value { names, equals } => names.iter().any(|name| {
            words.iter().any(|word| {
                word.strip_prefix(*name)
                    .and_then(|rest| rest.strip_prefix('='))
                    .is_some_and(|value| value == *equals)
            }) || words
                .windows(2)
                .any(|pair| pair[0] == *name && pair[1] == *equals)
        }),
        Atom::Words(expected) => words.iter().any(|word| expected.contains(&word.as_str())),
        Atom::Root => paths.root_targets == RootTargets::RootOrUnavailable,
        Atom::Output => match floor_output(words) {
            OutputForm::NoOutput => false,
            OutputForm::Unsupported => true,
            OutputForm::Path(path) => paths.output_outside_git != Some(path),
        },
    }
}

/// An expanded word may supply every atom of a row for this program, including several words.
pub(crate) fn possible_floor_denial(names: [&str; 3]) -> Option<FloorHit> {
    FLOOR
        .iter()
        .position(|row| names.contains(&row.program))
        .map(FloorHit)
}

/// Raw occurrences include short-cluster characters and tokens after a terminator or value name.
pub(super) fn option_present(word: &str, name: &str) -> bool {
    word == name
        || (name.starts_with("--")
            && word
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('=')))
        || (name.len() == 2
            && !name.starts_with("--")
            && word.starts_with('-')
            && !word.starts_with("--")
            && word[1..].contains(char::from(name.as_bytes()[1])))
}

#[cfg(test)]
mod tests;
