//! Current executable selector syntax retains original literals without supplying native observations.

use std::borrow::Cow;

use super::{
    MAX_WORKTREE_COMMAND_PATTERN_BYTES, WorktreeCommandPattern, WorktreeCommandPatternError,
};

/// Maximum decoded UTF-8 bytes in either source executable-selector form.
pub const MAX_COMMAND_SELECTOR_BYTES: usize = MAX_WORKTREE_COMMAND_PATTERN_BYTES;

/// A validated absolute literal spelling, without existence, access or canonical-name proof.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiteralCommandSelector<'source>(&'source str);

/// A validated literal backed by source text or owned runtime storage.
#[derive(Debug)]
pub struct CommandLiteral<'source>(Cow<'source, str>);

/// A source selector classified by syntax, without native binding or command admission.
#[derive(Debug)]
pub enum CommandSelector<'source> {
    /// Presence and canonical projection require an original native selection observation.
    Literal(CommandLiteral<'source>),
    /// An allow requires an execute effect and the actual original worktree binding.
    Worktree(WorktreeCommandPattern<'source>),
}

/// A fixed selector-syntax failure without rejected text or library error chains.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum CommandSelectorError {
    /// The complete selector must contain between one and 4,096 decoded bytes.
    #[error("command selector has an invalid byte length")]
    Length,
    /// Only absolute literals or explicit `./` patterns are supported.
    #[error("command selector requires an absolute or worktree prefix")]
    Prefix,
    /// After the absolute prefix, components must be nonempty and different from dot/dot-dot.
    #[error("literal command selector has an invalid component")]
    Component,
    /// Absolute literals cannot contain controls, globs, classes, braces or backslashes.
    #[error("literal command selector uses unsupported syntax")]
    Syntax,
    /// The nested cause contains only fixed conditions, never source text or a library payload.
    #[error("worktree command selector is invalid: {0}")]
    Pattern(WorktreeCommandPatternError),
}

impl<'source> LiteralCommandSelector<'source> {
    /// Validates an absolute literal without resolving aliases or checking the filesystem.
    ///
    /// Dollar signs, tildes and whitespace are literal component bytes, never expansion requests.
    /// Existing, missing and canonical spellings need their separate native checks before use.
    ///
    /// # Errors
    ///
    /// Refuses invalid length, prefixes, components or unsupported literal syntax.
    pub fn compile(text: &'source str) -> Result<Self, CommandSelectorError> {
        if text.is_empty() || text.len() > MAX_COMMAND_SELECTOR_BYTES {
            return Err(CommandSelectorError::Length);
        }
        let path = text.strip_prefix('/').ok_or(CommandSelectorError::Prefix)?;
        if path.chars().any(|character| {
            character.is_control() || matches!(character, '*' | '?' | '[' | ']' | '{' | '}' | '\\')
        }) {
            return Err(CommandSelectorError::Syntax);
        }
        if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
            return Err(CommandSelectorError::Component);
        }
        Ok(Self(text))
    }

    /// Borrows the exact source spelling, without replacing aliases or a missing suffix.
    #[must_use]
    pub const fn as_str(self) -> &'source str {
        self.0
    }
}

impl CommandLiteral<'_> {
    /// Borrows the validated literal spelling.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Borrows a Copy view for native source classification.
    pub(crate) fn borrowed(&self) -> LiteralCommandSelector<'_> {
        LiteralCommandSelector(&self.0)
    }

    fn into_owned(self) -> CommandLiteral<'static> {
        CommandLiteral(Cow::Owned(self.0.into_owned()))
    }
}

impl<'source> CommandSelector<'source> {
    /// Validates and classifies a source executable spelling without changing its bytes.
    ///
    /// Native selection, present/missing classification and canonical projection remain unchecked.
    /// The complete-rule compiler must separately require execute effects for worktree allows.
    ///
    /// # Errors
    ///
    /// Refuses unsupported literal/pattern syntax or unavailable pattern storage.
    pub fn compile(text: &'source str) -> Result<Self, CommandSelectorError> {
        if text.starts_with("./") {
            WorktreeCommandPattern::compile(text)
                .map(Self::Worktree)
                .map_err(CommandSelectorError::Pattern)
        } else {
            LiteralCommandSelector::compile(text)
                .map(|literal| Self::Literal(CommandLiteral(Cow::Borrowed(literal.as_str()))))
        }
    }

    /// Borrows the complete original spelling regardless of selector form.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Literal(literal) => literal.as_str(),
            Self::Worktree(pattern) => pattern.as_str(),
        }
    }

    /// Retains the validated selector after its source buffer is released.
    #[must_use]
    pub fn into_owned(self) -> CommandSelector<'static> {
        match self {
            Self::Literal(literal) => CommandSelector::Literal(literal.into_owned()),
            Self::Worktree(pattern) => CommandSelector::Worktree(pattern.into_owned()),
        }
    }
}

#[cfg(test)]
mod tests;
