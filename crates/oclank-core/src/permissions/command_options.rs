//! User option declarations compile into unambiguous predicates without executable or argv authority.

use std::collections::{BTreeMap, BTreeSet};

mod arguments;
pub use arguments::{CommandArgument, CommandArgumentError, CommandArgumentProblem};
mod layout;
pub use layout::CommandArgumentLayout;

#[expect(
    missing_docs,
    reason = "Declaration locations and failure names describe their fixed values"
)]
mod error;
pub use error::{OptionDeclarationError, OptionDeclarationList, OptionDeclarationProblem};

/// One occurrence's required value count and alternative value predicates.
pub enum CommandOptionArity<'a> {
    /// Consumes no value.
    Flag,
    /// Consumes exactly one value, satisfying at least one retained predicate.
    Value(Vec<CommandOptionConstraint<'a>>),
}

/// A source-declared comparison; path checks still require independent native facts.
pub enum CommandOptionConstraint<'a> {
    /// Does not constrain the value beyond mandatory permission checks.
    Any,
    /// Requires exact original bytes, including empty strings or further equals signs.
    Literal(&'a str),
    /// Requires an explicit path under the original worktree or session temporary root.
    WorktreePath,
    /// Requires an explicit path under a supported declared root or the worktree/temp roots.
    DeclaredPath,
    /// Cannot match a path value; it is never replaced by an unconstrained predicate.
    NoPath,
}

/// Derived user-rule predicates, borrowing source text without replacing its ordered projection.
///
/// Neither these arities nor their option names supply independent executable grammar for denies.
pub struct CommandOptions<'a> {
    allowed: BTreeMap<&'a str, CommandOptionArity<'a>>,
    denied: BTreeSet<&'a str>,
}

impl<'a> CommandOptions<'a> {
    /// Compiles the complete allow and deny lists, retaining duplicate value alternatives.
    ///
    /// # Errors
    ///
    /// Rejects malformed declarations, conditioned denies, conflicting arities and ambiguous
    /// single-dash long/short names. An error identifies only the list, index and fixed cause.
    pub fn compile(
        allow: &'a [String],
        deny: &'a [String],
    ) -> Result<Self, OptionDeclarationError> {
        Self::compile_texts(
            allow.iter().map(String::as_str),
            deny.iter().map(String::as_str),
        )
    }

    /// Compiles borrowed declarations from string arrays or checked JSON fields.
    pub(crate) fn compile_texts(
        allow: impl IntoIterator<Item = &'a str>,
        deny: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, OptionDeclarationError> {
        let mut result = Self {
            allowed: BTreeMap::new(),
            denied: BTreeSet::new(),
        };
        let mut prefixes = BTreeMap::new();
        for (index, text) in allow.into_iter().enumerate() {
            let check =
                |problem| OptionDeclarationError::new(OptionDeclarationList::Allow, index, problem);
            validate_text(text).map_err(check)?;
            let (name, value) = text
                .split_once('=')
                .map_or((text, None), |(name, value)| (name, Some(value)));
            validate_name(name, &mut prefixes).map_err(check)?;
            if name == "--" && value.is_some() {
                return Err(check(OptionDeclarationProblem::TerminatorValue));
            }
            let value = value.map(constraint).transpose().map_err(check)?;
            match result.allowed.entry(name) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(match value {
                        Some(value) => CommandOptionArity::Value(vec![value]),
                        None => CommandOptionArity::Flag,
                    });
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    match (entry.get_mut(), value) {
                        (CommandOptionArity::Flag, None) => {}
                        (CommandOptionArity::Value(values), Some(next)) => values.push(next),
                        _ => return Err(check(OptionDeclarationProblem::ConflictingArity)),
                    }
                }
            }
        }
        for (index, text) in deny.into_iter().enumerate() {
            let check =
                |problem| OptionDeclarationError::new(OptionDeclarationList::Deny, index, problem);
            validate_text(text).map_err(check)?;
            if text.contains('=') {
                return Err(check(OptionDeclarationProblem::ConditionedDeny));
            }
            validate_name(text, &mut prefixes).map_err(check)?;
            result.denied.insert(text);
        }
        Ok(result)
    }

    /// Returns the declared arity and alternatives for an exact option name.
    #[must_use]
    pub fn allowed(&self, name: &str) -> Option<&CommandOptionArity<'a>> {
        self.allowed.get(name)
    }

    /// Checks an exact occurrence name; a consumed value is not an option occurrence.
    #[must_use]
    pub fn denied(&self, name: &str) -> bool {
        self.denied.contains(name)
    }
}

fn validate_text(text: &str) -> Result<(), OptionDeclarationProblem> {
    if text.is_empty() || text.len() > 4096 || text.chars().any(char::is_control) {
        Err(OptionDeclarationProblem::InvalidText)
    } else {
        Ok(())
    }
}

fn validate_name(
    name: &str,
    prefixes: &mut BTreeMap<u8, bool>,
) -> Result<(), OptionDeclarationProblem> {
    if name == "--" {
        return Ok(());
    }
    let (single_dash, rest) = if let Some(rest) = name.strip_prefix("--") {
        (false, rest)
    } else if let Some(rest) = name.strip_prefix('-') {
        (true, rest)
    } else {
        return Err(OptionDeclarationProblem::InvalidName);
    };
    let Some((&first, remaining)) = rest.as_bytes().split_first() else {
        return Err(OptionDeclarationProblem::InvalidName);
    };
    let short = remaining.is_empty();
    if !first.is_ascii_alphanumeric()
        || (single_dash && !short && !first.is_ascii_alphabetic())
        || remaining
            .iter()
            .any(|byte| !byte.is_ascii_alphanumeric() && !matches!(byte, b'_' | b'-'))
    {
        return Err(OptionDeclarationProblem::InvalidName);
    }
    if single_dash
        && prefixes
            .insert(first, short)
            .is_some_and(|previous| previous != short)
    {
        return Err(OptionDeclarationProblem::AmbiguousPrefix);
    }
    Ok(())
}

fn constraint(value: &str) -> Result<CommandOptionConstraint<'_>, OptionDeclarationProblem> {
    match value {
        "*" => Ok(CommandOptionConstraint::Any),
        "path" | "path:worktree" => Ok(CommandOptionConstraint::WorktreePath),
        "path:declared" => Ok(CommandOptionConstraint::DeclaredPath),
        "path:none" => Ok(CommandOptionConstraint::NoPath),
        other if other.starts_with("path:") => Err(OptionDeclarationProblem::UnknownPathConstraint),
        other => Ok(CommandOptionConstraint::Literal(other)),
    }
}

#[cfg(test)]
mod tests;
