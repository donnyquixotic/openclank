//! Root-anchored native-byte protection predicates, independent of filesystem authority.

use std::collections::TryReserveError;
use std::ops::Range;
use std::str::FromStr;

/// Maximum decoded UTF-8 bytes in one custom protected-path pattern.
pub const MAX_PROTECTED_PATTERN_BYTES: usize = 4_096;

/// A compiled custom restriction retaining its exact original spelling.
///
/// Compilation supplies no credential, native binding or permission proof.
#[derive(Debug)]
pub struct ProtectedPattern {
    text: String,
    components: Vec<Range<usize>>,
}

/// Why custom protection syntax or native-component evaluation cannot proceed.
#[derive(Debug, thiserror::Error)]
pub enum ProtectedPatternError {
    /// Decoded text must contain between one and 4,096 bytes.
    #[error("protected pattern has an invalid byte length")]
    Length,
    /// Pattern components must be relative, nonempty and different from dot/dot-dot.
    #[error("protected pattern has an invalid component")]
    Component,
    /// Controls, interpolation, escapes, classes and non-whole recursive stars refuse.
    #[error("protected pattern uses unsupported syntax")]
    Syntax,
    /// The caller must provide normalized nonempty native components without separators.
    #[error("protected candidate has an invalid native component")]
    Candidate,
    /// Evaluation must refuse rather than treating allocation failure as a nonmatch.
    #[error("protected pattern resources are unavailable")]
    Resources(#[from] TryReserveError),
}

/// A location's relationship to one custom restriction, regardless of existing entry kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtectedLocation {
    /// Neither this entry nor any possible descendant is protected.
    Unprotected,
    /// A possible descendant is protected; namespace replacement/removal must refuse.
    Reserved,
    /// This entry or one of its ancestors matches, protecting the whole subtree.
    Protected,
}

impl FromStr for ProtectedPattern {
    type Err = ProtectedPatternError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.is_empty() || text.len() > MAX_PROTECTED_PATTERN_BYTES {
            return Err(ProtectedPatternError::Length);
        }
        if text.starts_with(['~', '!'])
            || text.chars().any(|character| {
                character.is_control()
                    || matches!(character, '\\' | ':' | '[' | ']' | '{' | '}' | '$')
            })
        {
            return Err(ProtectedPatternError::Syntax);
        }
        let mut components = Vec::new();
        components.try_reserve_exact(text.split('/').count())?;
        let mut start = 0;
        for component in text.split('/') {
            if matches!(component, "" | "." | "..") {
                return Err(ProtectedPatternError::Component);
            }
            if component != "**" && component.as_bytes().windows(2).any(|pair| pair == b"**") {
                return Err(ProtectedPatternError::Syntax);
            }
            components.push(start..start + component.len());
            start += component.len() + 1;
        }
        let mut owned = String::new();
        owned.try_reserve_exact(text.len())?;
        owned.push_str(text);
        Ok(Self {
            text: owned,
            components,
        })
    }
}

impl ProtectedPattern {
    /// Borrows the exact decoded source spelling, without normalization or expansion.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Classifies normal native components relative to the original worktree root.
    ///
    /// An empty sequence denotes the root. Matching is case-sensitive over bytes,
    /// including invalid UTF-8, and protects descendants of every matched entry.
    /// Reservation asks whether any future descendant could match, without tree access.
    /// The caller still needs confinement, credentials and current native binding proofs.
    ///
    /// # Errors
    ///
    /// Refuses non-normal candidate components or unavailable bounded matcher storage.
    pub fn classify(
        &self,
        components: &[&[u8]],
    ) -> Result<ProtectedLocation, ProtectedPatternError> {
        if components.iter().any(|part| {
            matches!(*part, b"" | b"." | b"..") || part.contains(&b'/') || part.contains(&0)
        }) {
            return Err(ProtectedPatternError::Candidate);
        }
        let mut states = zeroes(self.components.len() + 1)?;
        let mut next = zeroes(states.len())?;
        let mut bytes = zeroes(self.text.len() + 1)?;
        states[0] = true;
        self.skip_recursive(&mut states);
        for component in components {
            if states[self.components.len()] {
                return Ok(ProtectedLocation::Protected);
            }
            next.fill(false);
            for (index, range) in self.components.iter().enumerate() {
                if !states[index] {
                    continue;
                }
                let part = &self.text.as_bytes()[range.clone()];
                if part == b"**" {
                    next[index] = true;
                } else if component_matches(part, component, &mut bytes) {
                    next[index + 1] = true;
                }
            }
            self.skip_recursive(&mut next);
            std::mem::swap(&mut states, &mut next);
        }
        Ok(if states[self.components.len()] {
            ProtectedLocation::Protected
        } else if states.iter().any(|state| *state) {
            ProtectedLocation::Reserved
        } else {
            ProtectedLocation::Unprotected
        })
    }

    fn skip_recursive(&self, states: &mut [bool]) {
        for (index, range) in self.components.iter().enumerate() {
            if states[index] && &self.text.as_bytes()[range.clone()] == b"**" {
                states[index + 1] = true;
            }
        }
    }
}

fn zeroes(length: usize) -> Result<Vec<bool>, TryReserveError> {
    let mut states = Vec::new();
    states.try_reserve_exact(length)?;
    states.resize(length, false);
    Ok(states)
}

fn component_matches(pattern: &[u8], component: &[u8], storage: &mut [bool]) -> bool {
    let states = &mut storage[..=pattern.len()];
    states.fill(false);
    states[0] = true;
    for (index, byte) in pattern.iter().enumerate() {
        states[index + 1] = states[index] && *byte == b'*';
    }
    for byte in component {
        let mut previous = states[0];
        states[0] = false;
        for (index, token) in pattern.iter().enumerate() {
            let old = states[index + 1];
            states[index + 1] = if *token == b'*' {
                old || states[index]
            } else {
                previous && (*token == b'?' || token == byte)
            };
            previous = old;
        }
    }
    states[pattern.len()]
}

#[cfg(test)]
mod tests;
