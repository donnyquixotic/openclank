//! Configured exclusion grammar and byte matching. The path boundary supplies
//! confined native components; the source loader separately checks credentials.

use std::fmt;
use std::str::FromStr;

/// Maximum UTF-8 bytes in one configured exclusion before normalization.
pub const MAX_SECRET_PATTERN_BYTES: usize = 4_096;

/// A validated configured exclusion with its canonical ASCII-lowercase spelling.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SecretPattern(String);

/// Why a configured secret exclusion cannot be parsed; diagnostics omit its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SecretPatternError {
    /// At least one byte is required.
    #[error("secret exclusion pattern is empty")]
    Empty,
    /// The bound applies before ASCII normalization.
    #[error("secret exclusion pattern exceeds {MAX_SECRET_PATTERN_BYTES} bytes")]
    TooLong,
    /// Components must be nonempty and relative, excluding `.` and `..`.
    #[error("secret exclusion requires nonempty relative components other than . or ..")]
    InvalidComponent,
    /// Controls, negation, escapes, character classes and alternatives are unsupported.
    #[error("secret exclusion uses unsupported syntax")]
    UnsupportedSyntax,
    /// Adjacent stars are accepted only as an entire `**` component.
    #[error("adjacent stars require a whole ** component")]
    AdjacentStars,
}

impl FromStr for SecretPattern {
    type Err = SecretPatternError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.is_empty() {
            return Err(SecretPatternError::Empty);
        }
        if text.len() > MAX_SECRET_PATTERN_BYTES {
            return Err(SecretPatternError::TooLong);
        }
        if text.starts_with('!')
            || text.chars().any(|character| {
                character.is_control() || matches!(character, '\\' | ':' | '[' | ']' | '{' | '}')
            })
        {
            return Err(SecretPatternError::UnsupportedSyntax);
        }
        for component in text.split('/') {
            if matches!(component, "" | "." | "..") {
                return Err(SecretPatternError::InvalidComponent);
            }
            if component != "**" && component.as_bytes().windows(2).any(|pair| pair == b"**") {
                return Err(SecretPatternError::AdjacentStars);
            }
        }
        Ok(Self(text.to_ascii_lowercase()))
    }
}

impl fmt::Display for SecretPattern {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl SecretPattern {
    /// Borrows the canonical spelling without expanding or trimming it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Matches normal native components of a confined, lexically normalized path.
    /// A match at any depth also excludes descendants. Only ASCII letters fold;
    /// `?` consumes one encoded byte, including within non-UTF-8 names.
    ///
    /// An empty component sequence represents the requested root and matches
    /// only patterns composed entirely of `**` components. This grants no access.
    #[must_use]
    pub fn matches_components<'a>(&self, components: impl IntoIterator<Item = &'a [u8]>) -> bool {
        let pattern: Vec<_> = self.0.split('/').collect();
        let mut states = vec![false; pattern.len() + 1];
        let mut next = vec![false; pattern.len() + 1];
        states[0] = true;
        skip_recursive(&pattern, &mut states);
        if states[pattern.len()] {
            return true;
        }
        for component in components {
            next.fill(false);
            next[0] = true;
            for (index, part) in pattern.iter().enumerate() {
                if !states[index] {
                    continue;
                }
                if *part == "**" {
                    next[index] = true;
                } else if component_matches(part.as_bytes(), component) {
                    next[index + 1] = true;
                }
            }
            skip_recursive(&pattern, &mut next);
            if next[pattern.len()] {
                return true;
            }
            std::mem::swap(&mut states, &mut next);
        }
        false
    }
}

fn skip_recursive(pattern: &[&str], states: &mut [bool]) {
    for (index, part) in pattern.iter().enumerate() {
        if *part == "**" && states[index] {
            states[index + 1] = true;
        }
    }
}

fn component_matches(pattern: &[u8], component: &[u8]) -> bool {
    let (mut pattern_at, mut component_at) = (0, 0);
    let mut star = None;
    while component_at < component.len() {
        if pattern.get(pattern_at) == Some(&b'*') {
            pattern_at += 1;
            star = Some((pattern_at, component_at));
        } else if pattern.get(pattern_at).is_some_and(|byte| {
            *byte == b'?' || byte.eq_ignore_ascii_case(&component[component_at])
        }) {
            pattern_at += 1;
            component_at += 1;
        } else if let Some((after_star, consumed)) = star {
            component_at = consumed + 1;
            pattern_at = after_star;
            star = Some((after_star, component_at));
        } else {
            return false;
        }
    }
    pattern[pattern_at..].iter().all(|byte| *byte == b'*')
}

#[cfg(test)]
mod tests;
