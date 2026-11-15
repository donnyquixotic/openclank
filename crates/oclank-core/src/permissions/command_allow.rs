//! Snapshot allow predicates consume held argument facts without changing independent deny grammar.

use std::str::FromStr as _;

use super::{
    CommandAllow, CommandArgument, CommandArgumentError, CommandArgumentLayout, CommandEffect,
    CommandOptionArity, CommandOptionConstraint, CommandPaths, CommandScreenDenial,
    CommandSelector, CommandSpelling, CommandView, ProtectedLocation, ProtectedPattern, Spelling,
    WorktreeCommandPatternError, command_screen,
};
use crate::record::Policy;
use crate::redact::Redactor;

/// Paired destinations retained by one native preparation; no access or recheck is implied.
#[derive(Clone, Copy, Debug)]
pub struct CommandPath<'a> {
    /// Lexical and resolved entries, qualified for the global secret predicate.
    pub spellings: [CommandSpelling<'a>; 2],
    /// Both W-relative names, or None when either destination lies outside W.
    pub worktree: Option<[&'a Spelling; 2]>,
    /// False covers overlap in either direction with any bound Git location, or unavailable evidence.
    pub outside_git: bool,
}

/// A candidate's independent native classification, before any allow declaration is read.
#[derive(Clone, Copy, Debug)]
pub enum CommandArgumentKind<'a> {
    /// Empty data cannot satisfy an explicit path predicate.
    Empty,
    /// A missing bare name is data unless an option explicitly classifies it as a path.
    BareMissing(CommandPath<'a>),
    /// A path-looking original or derived value, with complete lexical/resolved destinations.
    Path(CommandPath<'a>),
    /// Native resolution failed; no allow can authorize this invocation.
    Unavailable,
}

/// One exact original word or derived comparison value, observed only once by preparation.
#[derive(Clone, Copy, Debug)]
pub struct CommandArgumentFact<'a> {
    /// Includes complete words and the candidate suffixes of equals/short-option forms.
    pub value: &'a str,
    /// Native facts are independent of the rule's option declarations.
    pub kind: CommandArgumentKind<'a>,
}

/// A reached comparison/storage failure stops evaluation instead of widening to another rule.
#[derive(Debug, thiserror::Error)]
pub enum CommandAllowError {
    /// A symbolic worktree comparison could not be completed.
    #[error(transparent)]
    Pattern(#[from] WorktreeCommandPatternError),
    /// The reached argv layout could not retain all original tokens.
    #[error("command allow argument storage is unavailable")]
    Storage,
}

/// Finds the first eligible current-source row in snapshot order.
///
/// Callers must first establish `CommandDecision::Ask(None)` with [`super::command_decision`]
/// over the same held facts, snapshot, live policy and current deny rows. This predicate does
/// not evaluate denials or mandatory approval and cannot authorize execution by itself.
///
/// # Errors
/// Returns a reached selector or argument-storage failure; ordinary grammar mismatches skip a row.
pub fn first_command_allow<'rules>(
    redactor: &Redactor,
    snapshot: &Policy,
    live: &Policy,
    command: CommandView<'_>,
    rules: &'rules [CommandAllow],
) -> Result<Option<&'rules CommandAllow>, CommandAllowError> {
    let facts = command.arguments;
    if facts
        .iter()
        .any(|fact| matches!(fact.kind, CommandArgumentKind::Unavailable))
    {
        return Ok(None);
    }
    for rule in rules {
        if !selected(rule, command)? {
            continue;
        }
        let Some(layout) = layout(rule, command.words)? else {
            continue;
        };
        if arguments_match(rule, &layout, facts)
            && paths_match(redactor, snapshot, live, command, facts, rule, &layout)
        {
            return Ok(Some(rule));
        }
    }
    Ok(None)
}

/// Rechecks only the selected row's held path eligibility against snapshot and latest live policy.
///
/// # Errors
/// Returns unavailable argument storage; no native observation or rule reselection occurs.
pub fn command_allow_paths(
    redactor: &Redactor,
    snapshot: &Policy,
    live: &Policy,
    command: CommandView<'_>,
    rule: &CommandAllow,
) -> Result<bool, CommandAllowError> {
    let facts = command.arguments;
    let Some(layout) = layout(rule, command.words)? else {
        return Ok(false);
    };
    Ok(paths_match(
        redactor, snapshot, live, command, facts, rule, &layout,
    ))
}

fn selected(
    rule: &CommandAllow,
    command: CommandView<'_>,
) -> Result<bool, WorktreeCommandPatternError> {
    match &rule.selector {
        Some(CommandSelector::Literal(literal)) => {
            Ok(command.worktree_components.is_none() && literal.as_str() == command.canonical)
        }
        Some(CommandSelector::Worktree(pattern))
            if matches!(rule.effect, CommandEffect::Execute) =>
        {
            command
                .worktree_components
                .map_or(Ok(false), |parts| pattern.matches(parts))
        }
        None | Some(CommandSelector::Worktree(_)) => Ok(false),
    }
}

fn layout<'rule, 'argv>(
    rule: &'rule CommandAllow,
    words: &'argv [String],
) -> Result<Option<CommandArgumentLayout<'rule, 'argv>>, CommandAllowError> {
    match rule
        .options
        .parse_layout(words, &rule.subcommands, rule.max_positionals)
    {
        Ok(layout) => Ok(layout),
        Err(CommandArgumentError::Mismatch { .. }) => Ok(None),
        Err(CommandArgumentError::Storage) => Err(CommandAllowError::Storage),
    }
}

fn fact<'a>(facts: &[CommandArgumentFact<'a>], value: &str) -> Option<CommandArgumentKind<'a>> {
    facts
        .iter()
        .find(|fact| fact.value == value)
        .map(|fact| fact.kind)
}

const fn destination(kind: CommandArgumentKind<'_>) -> Option<CommandPath<'_>> {
    match kind {
        CommandArgumentKind::BareMissing(path) | CommandArgumentKind::Path(path) => Some(path),
        CommandArgumentKind::Empty | CommandArgumentKind::Unavailable => None,
    }
}

fn arguments_match(
    rule: &CommandAllow,
    layout: &CommandArgumentLayout<'_, '_>,
    facts: &[CommandArgumentFact<'_>],
) -> bool {
    let values = layout.arguments().iter().all(|argument| match argument {
        CommandArgument::Value(name, value) => {
            let (Some(CommandOptionArity::Value(constraints)), Some(kind)) =
                (rule.options.allowed(name), fact(facts, value))
            else {
                return false;
            };
            constraints.iter().any(|constraint| match constraint {
                CommandOptionConstraint::Any => true,
                CommandOptionConstraint::Literal(literal) => literal == value,
                CommandOptionConstraint::NoPath => matches!(
                    kind,
                    CommandArgumentKind::Empty | CommandArgumentKind::BareMissing(_)
                ),
                CommandOptionConstraint::WorktreePath | CommandOptionConstraint::DeclaredPath => {
                    destination(kind).is_some_and(|path| path.worktree.is_some())
                }
            })
        }
        CommandArgument::Operand(_) | CommandArgument::Flag(_) | CommandArgument::Terminator => {
            true
        }
    });
    values
        && layout.positionals().all(|value| match fact(facts, value) {
            Some(CommandArgumentKind::Empty | CommandArgumentKind::BareMissing(_)) => true,
            Some(CommandArgumentKind::Path(path)) => {
                !matches!(rule.positional_paths, CommandPaths::None) && path.worktree.is_some()
            }
            Some(CommandArgumentKind::Unavailable) | None => false,
        })
}

fn paths_match(
    redactor: &Redactor,
    snapshot: &Policy,
    live: &Policy,
    command: CommandView<'_>,
    facts: &[CommandArgumentFact<'_>],
    rule: &CommandAllow,
    layout: &CommandArgumentLayout<'_, '_>,
) -> bool {
    if !facts.iter().all(|fact| match fact.kind {
        CommandArgumentKind::Path(path) => writable(rule, path, snapshot, live),
        CommandArgumentKind::Unavailable => false,
        CommandArgumentKind::Empty | CommandArgumentKind::BareMissing(_) => true,
    }) {
        return false;
    }
    layout.arguments().iter().all(|argument| {
        let CommandArgument::Value(name, value) = argument else {
            return true;
        };
        let Some(CommandOptionArity::Value(constraints)) = rule.options.allowed(name) else {
            return false;
        };
        if !constraints.iter().any(|constraint| {
            matches!(
                constraint,
                CommandOptionConstraint::WorktreePath | CommandOptionConstraint::DeclaredPath
            )
        }) {
            return true;
        }
        let Some(path) = fact(facts, value).and_then(destination) else {
            return false;
        };
        command_screen(
            redactor,
            snapshot,
            live,
            &[],
            &path.spellings,
            command.data_roots,
        ) != Some(CommandScreenDenial::SecretExclusion)
            && writable(rule, path, snapshot, live)
    })
}

fn writable(rule: &CommandAllow, path: CommandPath<'_>, snapshot: &Policy, live: &Policy) -> bool {
    let Some(names) = path.worktree else {
        return false;
    };
    if matches!(rule.effect, CommandEffect::Read) {
        return true;
    }
    path.outside_git
        && names.iter().all(|name| {
            !builtin_protected(name) && !protected(snapshot, name) && !protected(live, name)
        })
}

/// Built-in write protection includes ancestors of the reserved entries.
pub(crate) fn builtin_protected(spelling: &Spelling) -> bool {
    let parts = spelling.components();
    parts.is_empty()
        || (parts.first().is_some_and(|part| part == b".oclank")
            && (parts.len() == 1
                || parts.get(1).is_some_and(|part| part == b"worktrees")
                || (parts.len() == 2 && parts[1] == b"config.toml")))
}

/// An invalid held pattern remains protected rather than supplying an approval fallback.
pub(crate) fn protected(policy: &Policy, spelling: &Spelling) -> bool {
    let parts: Vec<&[u8]> = spelling.components().iter().map(Vec::as_slice).collect();
    policy.protected_paths.iter().any(|text| {
        ProtectedPattern::from_str(text)
            .and_then(|pattern| pattern.classify(&parts))
            .map_or(true, |location| location != ProtectedLocation::Unprotected)
    })
}

#[cfg(test)]
mod tests;
