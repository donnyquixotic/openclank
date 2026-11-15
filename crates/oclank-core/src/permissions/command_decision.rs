//! Pure command decisions short-circuit from global screens through floor, current denies and asks.

use super::{
    CommandArgumentFact, CommandScreenDenial, CommandSelector, CommandSpelling, FloorHit,
    FloorPathFacts, MandatoryApproval, Spelling, WorktreeCommandPatternError, command_screen,
    floor_denial, mandatory_approval, user_deny_matches,
};
use crate::record::Policy;
use crate::redact::Redactor;

/// A borrowed row from the same current source pass as the published live policy.
#[derive(Clone, Copy, Debug)]
pub struct CurrentDeny<'a> {
    /// Absolute live `deny_rules` position, including the floor prefix and inactive rows.
    pub index: u32,
    /// None is a literal classified inactive by that source pass.
    pub selector: Option<&'a CommandSelector<'a>>,
    /// Validated original-word predicates; whole-entry `*` requires a word.
    pub subcommands: &'a [String],
    /// Present lists are nonempty; `*` is literal here.
    pub any_arg: Option<&'a [String]>,
}

/// Held facts from one successfully resolved invocation, without native objects or permission.
#[derive(Clone, Copy, Debug)]
pub struct CommandView<'a> {
    /// Every original argument and complete derived byte value.
    pub values: &'a [&'a [u8]],
    /// Qualified lexical and resolved spellings, each in its own entry.
    pub spellings: &'a [CommandSpelling<'a>],
    /// Recorded and canonical absolute data-directory spellings; neither may be unavailable.
    pub data_roots: [&'a Spelling; 2],
    /// Native final components of `argv[0]`, lookup and canonical paths, in that order.
    pub names: [&'a str; 3],
    /// The selected executable's complete canonical UTF-8 name.
    pub canonical: &'a str,
    /// Complete canonical W-relative components, or None for an established outside target.
    pub worktree_components: Option<&'a [&'a [u8]]>,
    /// Unchanged `argv[1..]`.
    pub words: &'a [String],
    /// Original and derived candidate classifications from the same native preparation.
    pub arguments: &'a [CommandArgumentFact<'a>],
    /// Belongs to these words and the same working directory and Git locations.
    pub floor_paths: FloorPathFacts<'a>,
}

/// A denial or fresh-answer requirement; this phase supplies no allow result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandDecision {
    /// Maps to the existing credential-in-arguments reason.
    Credential,
    /// Maps to the existing secret-exclusion reason.
    SecretExclusion,
    /// The catalog position later acquires the live policy sequence.
    Floor(FloorHit),
    /// Absolute live deny position, later paired with the live policy sequence.
    UserDeny(u32),
    /// Both forms have no rule; Some requires a fresh answer on every invocation.
    Ask(Option<MandatoryApproval>),
}

/// Evaluates real command predicates in order against held facts and current-source rows.
///
/// Rows retain published floor/Global/Repository/Project ordering and absolute positions;
/// supply only current user rows after the code-owned floor, never historical record decoding.
/// Command and screen inputs obey their preparation requirements. Both ask cases have no rule.
///
/// # Errors
///
/// Propagates a reached worktree comparison/storage error before admission; earlier winners
/// do not evaluate later rows and an error never falls back to an ask.
pub fn command_decision(
    redactor: &Redactor,
    snapshot: &Policy,
    live: &Policy,
    command: CommandView<'_>,
    rows: &[CurrentDeny<'_>],
) -> Result<CommandDecision, WorktreeCommandPatternError> {
    if let Some(denial) = command_screen(
        redactor,
        snapshot,
        live,
        command.values,
        command.spellings,
        command.data_roots,
    ) {
        return Ok(match denial {
            CommandScreenDenial::Credential => CommandDecision::Credential,
            CommandScreenDenial::SecretExclusion => CommandDecision::SecretExclusion,
        });
    }
    if let Some(hit) = floor_denial(command.names, command.words, command.floor_paths) {
        return Ok(CommandDecision::Floor(hit));
    }
    for row in rows {
        if user_deny_matches(
            row.selector,
            row.subcommands,
            row.any_arg,
            command.canonical,
            command.worktree_components,
            command.words,
        )? {
            return Ok(CommandDecision::UserDeny(row.index));
        }
    }
    Ok(CommandDecision::Ask(mandatory_approval(
        command.names,
        command.words.first().map(String::as_str),
    )))
}

/// Unknown script words may satisfy any argument predicate, but cannot change a held selector.
pub(crate) fn script_command_decision(
    redactor: &Redactor,
    snapshot: &Policy,
    live: &Policy,
    command: CommandView<'_>,
    rows: &[CurrentDeny<'_>],
    unknown: bool,
) -> Result<CommandDecision, WorktreeCommandPatternError> {
    if !unknown {
        return command_decision(redactor, snapshot, live, command, rows);
    }
    if let Some(denial) = command_screen(
        redactor,
        snapshot,
        live,
        command.values,
        command.spellings,
        command.data_roots,
    ) {
        return Ok(match denial {
            CommandScreenDenial::Credential => CommandDecision::Credential,
            CommandScreenDenial::SecretExclusion => CommandDecision::SecretExclusion,
        });
    }
    if let Some(hit) = super::builtin::possible_floor_denial(command.names) {
        return Ok(CommandDecision::Floor(hit));
    }
    for row in rows {
        if user_deny_matches(
            row.selector,
            &[],
            None,
            command.canonical,
            command.worktree_components,
            &[],
        )? {
            return Ok(CommandDecision::UserDeny(row.index));
        }
    }
    Ok(CommandDecision::Ask(None))
}

#[cfg(test)]
mod tests;
