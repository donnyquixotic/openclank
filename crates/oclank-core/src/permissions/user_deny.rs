//! User denies compare current selectors and literal words without inferring option arities.

use super::{CommandSelector, WorktreeCommandPatternError, candidate_words};

/// Matches one current-source deny against prepared command facts.
///
/// `selector: None` is a literal classified inactive by the current load; an active literal
/// contains that load's canonical projection. Predicates come from the validated current
/// source, including a nonempty `any_arg` when present. `words` is unchanged `argv[1..]`.
/// `worktree_components` holds the complete canonical W-relative components, or `None`
/// for an established outside target, never unavailable facts. Literal denies apply inside W too.
/// Subcommands compare every original word; their whole-entry `*` requires at least one word.
/// `any_arg` compares candidate words, is unconditional when omitted, and treats `*` literally.
///
/// # Errors
///
/// Returns a symbolic path-comparison or storage error. The caller stops evaluation before
/// admission; an error is never a nonmatch or an approval fallback.
pub fn user_deny_matches(
    selector: Option<&CommandSelector<'_>>,
    subcommands: &[String],
    any_arg: Option<&[String]>,
    canonical: &str,
    worktree_components: Option<&[&[u8]]>,
    words: &[String],
) -> Result<bool, WorktreeCommandPatternError> {
    let selected = match selector {
        None => false,
        Some(CommandSelector::Literal(literal)) => literal.as_str() == canonical,
        Some(CommandSelector::Worktree(pattern)) => match worktree_components {
            Some(components) => pattern.matches(components)?,
            None => false,
        },
    };
    Ok(selected
        && (subcommands.is_empty()
            || subcommands.iter().any(|subcommand| {
                (subcommand == "*" && !words.is_empty()) || words.contains(subcommand)
            }))
        && any_arg.is_none_or(|entries| {
            words
                .iter()
                .flat_map(|word| candidate_words(word))
                .any(|comparison| entries.iter().any(|entry| entry.as_str() == comparison))
        }))
}

#[cfg(test)]
mod tests;
