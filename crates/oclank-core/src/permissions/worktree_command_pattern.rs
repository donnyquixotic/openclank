//! Worktree executable patterns compare complete native component sequences without native authority.

use std::borrow::Cow;
use std::collections::TryReserveError;

use super::component_pattern::component_matches;

/// Maximum decoded UTF-8 bytes in a worktree executable pattern, including `./`.
pub const MAX_WORKTREE_COMMAND_PATTERN_BYTES: usize = 4_096;

/// A symbolic executable selector retaining its complete original source spelling.
///
/// The caller must separately establish execute-only allow effects, original worktree
/// binding, a present native executable and every mandatory permission check.
#[derive(Debug)]
pub struct WorktreeCommandPattern<'source> {
    text: Cow<'source, str>,
    components: Vec<Cow<'source, [u8]>>,
}

/// A fixed syntax, candidate or storage failure without rejected text or library diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum WorktreeCommandPatternError {
    /// The complete decoded selector must contain at most 4,096 bytes.
    #[error("worktree command pattern has an invalid byte length")]
    Length,
    /// Only an explicit original-worktree selector beginning with `./` is supported here.
    #[error("worktree command pattern requires a relative selector prefix")]
    Prefix,
    /// Components must be nonempty and different from dot/dot-dot.
    #[error("worktree command pattern has an invalid component")]
    Component,
    /// Controls, interpolation, escapes, classes and non-whole adjacent stars refuse.
    #[error("worktree command pattern uses unsupported syntax")]
    Syntax,
    /// Candidates must contain only normalized nonempty native components without separators.
    #[error("worktree command candidate has an invalid native component")]
    Candidate,
    /// Storage failure must not become a nonmatch.
    #[error("worktree command pattern storage is unavailable")]
    Storage,
}

impl From<TryReserveError> for WorktreeCommandPatternError {
    fn from(_: TryReserveError) -> Self {
        Self::Storage
    }
}

impl<'source> WorktreeCommandPattern<'source> {
    /// Validates the exact `./` component grammar without enumerating the filesystem.
    ///
    /// # Errors
    ///
    /// Refuses unsupported syntax, invalid components or unavailable fallible storage.
    pub fn compile(text: &'source str) -> Result<Self, WorktreeCommandPatternError> {
        if text.is_empty() || text.len() > MAX_WORKTREE_COMMAND_PATTERN_BYTES {
            return Err(WorktreeCommandPatternError::Length);
        }
        let pattern = text
            .strip_prefix("./")
            .ok_or(WorktreeCommandPatternError::Prefix)?;
        if pattern.starts_with(['~', '!'])
            || pattern.chars().any(|character| {
                character.is_control()
                    || matches!(character, '\\' | ':' | '[' | ']' | '{' | '}' | '$')
            })
        {
            return Err(WorktreeCommandPatternError::Syntax);
        }
        let mut components = Vec::new();
        components.try_reserve_exact(pattern.split('/').count())?;
        for part in pattern.split('/') {
            if matches!(part, "" | "." | "..") {
                return Err(WorktreeCommandPatternError::Component);
            }
            if part != "**" && part.as_bytes().windows(2).any(|pair| pair == b"**") {
                return Err(WorktreeCommandPatternError::Syntax);
            }
            components.push(Cow::Borrowed(part.as_bytes()));
        }
        Ok(Self {
            text: Cow::Borrowed(text),
            components,
        })
    }

    /// Borrows the entire original selector, including `./`, without normalization.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Retains validated components after their source buffer is released.
    #[must_use]
    pub fn into_owned(self) -> WorktreeCommandPattern<'static> {
        WorktreeCommandPattern {
            text: Cow::Owned(self.text.into_owned()),
            components: self
                .components
                .into_iter()
                .map(|part| Cow::Owned(part.into_owned()))
                .collect(),
        }
    }

    /// Matches the complete canonical worktree-relative path as native bytes.
    ///
    /// Unlike a protected-path predicate, an ancestor match does not match its descendants.
    /// Matching is case-sensitive; `?` consumes one byte and `**` zero or more components.
    /// An empty sequence denotes the worktree root, without proving it is an executable.
    /// No matching result proves native identity, effect, confinement or command admission.
    ///
    /// # Errors
    ///
    /// Refuses any non-normal candidate component or unavailable bounded matcher storage.
    pub fn matches(&self, components: &[&[u8]]) -> Result<bool, WorktreeCommandPatternError> {
        if components.iter().any(|part| {
            matches!(*part, b"" | b"." | b"..") || part.contains(&b'/') || part.contains(&0)
        }) {
            return Err(WorktreeCommandPatternError::Candidate);
        }
        let mut states = zeroes(self.components.len() + 1)?;
        let mut next = zeroes(states.len())?;
        let mut bytes = zeroes(self.text.len() + 1)?;
        states[0] = true;
        self.skip_recursive(&mut states);
        for component in components {
            next.fill(false);
            for (index, part) in self.components.iter().enumerate() {
                if !states[index] {
                    continue;
                }
                if part.as_ref() == b"**" {
                    next[index] = true;
                } else if component_matches(part, component, &mut bytes) {
                    next[index + 1] = true;
                }
            }
            self.skip_recursive(&mut next);
            std::mem::swap(&mut states, &mut next);
        }
        Ok(states[self.components.len()])
    }

    fn skip_recursive(&self, states: &mut [bool]) {
        for (index, part) in self.components.iter().enumerate() {
            if states[index] && part.as_ref() == b"**" {
                states[index + 1] = true;
            }
        }
    }
}

fn zeroes(length: usize) -> Result<Vec<bool>, WorktreeCommandPatternError> {
    let mut states = Vec::new();
    states.try_reserve_exact(length)?;
    states.resize(length, false);
    Ok(states)
}

#[cfg(test)]
mod tests;
