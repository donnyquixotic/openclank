//! Pure command-rule proposals validate and screen held facts without probing sources or granting authority.

use std::convert::Infallible;

use serde_json::json;

use super::{
    CommandAllowError, CommandArgumentKind, CommandDecision, CommandRules, CommandView,
    CurrentDeny, DecodedSource, LiteralProjection, ParsedAllowRule, RuleSchemaError,
    SourceCommandError, SourceProjectionError, SourceScreenError, WorktreeCommandPatternError,
    command_decision, first_command_allow, runs_repository_code,
};
use crate::record::{JsonObject, MAX_INLINE_BYTES, Policy, PolicyTooLarge, Rule};
use crate::redact::{Redactor, presentation_withheld};

/// A complete normalized proposal and its bounded preview; neither is execution authority.
pub(crate) struct Proposal {
    rule: Rule,
    preview: String,
}

/// A class-only reason to keep a command's approval at yes/no.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Withheld {
    #[error("command requires a fresh yes/no answer")]
    Decision,
    #[error("command cannot be represented by a singleton rule")]
    Unrepresentable,
    #[error("generated rule does not match its creating command")]
    Mismatch,
    #[error("complete rule preview cannot be shown safely")]
    Preview,
    #[error(transparent)]
    Schema(#[from] RuleSchemaError),
    #[error(transparent)]
    Credentials(#[from] SourceScreenError),
    #[error(transparent)]
    Projection(#[from] SourceProjectionError<Infallible>),
    #[error(transparent)]
    Compilation(#[from] SourceCommandError),
    #[error(transparent)]
    Comparison(#[from] WorktreeCommandPatternError),
    #[error(transparent)]
    Eligibility(#[from] CommandAllowError),
    #[error(transparent)]
    Headroom(#[from] PolicyTooLarge),
    #[error(transparent)]
    Encoding(#[from] serde_json::Error),
}

impl Proposal {
    /// Generates from one schema-valid prepared invocation and the policies at prompt opening.
    ///
    /// Current denies must come from the live policy's actual source companion. Normalization
    /// reuses the held canonical executable; it performs no source access or native lookup.
    /// Storage must still revalidate the accepted rule through its durable transaction.
    ///
    /// # Errors
    /// Withholds a denied/mandatory call, an inexpressible or nonmatching rule, unavailable
    /// policy headroom, or a complete preview that cannot be safely displayed within bounds.
    pub(crate) fn generate(
        redactor: &Redactor,
        snapshot: &Policy,
        live: &Policy,
        command: CommandView<'_>,
        denies: &[CurrentDeny<'_>],
    ) -> Result<Self, Withheld> {
        if command_decision(redactor, snapshot, live, command, denies)?
            != CommandDecision::Ask(None)
        {
            return Err(Withheld::Decision);
        }
        let parsed = ParsedAllowRule::decode(fields(command)?)?;
        let mut projected = DecodedSource::proposed_rule(parsed)
            .screen_credentials(redactor)?
            .project_literals(redactor, |literal, _| {
                Ok::<_, Infallible>(LiteralProjection::Present(literal.as_str().to_owned()))
            })?;
        let commands = CommandRules::from_sources(None, Some(&projected), None)?;
        if first_command_allow(redactor, snapshot, live, command, commands.allows())?.is_none() {
            return Err(Withheld::Mismatch);
        }
        let rule = projected.rules.pop().ok_or(Withheld::Unrepresentable)?;
        let mut candidate = live.clone();
        candidate.rules.push(rule.clone());
        candidate.validate_size()?;
        let preview = preview(redactor, &rule)?;
        Ok(Self { rule, preview })
    }

    /// Borrows exactly the normalized object the preview describes.
    #[cfg(test)]
    pub(crate) const fn rule(&self) -> &Rule {
        &self.rule
    }

    /// Borrows the complete screened preview, without a truncation or replacement path.
    pub(crate) fn preview(&self) -> &str {
        &self.preview
    }

    /// Transfers the exact proposal after preview acceptance; storage still validates it afresh.
    pub(crate) fn into_rule(self) -> Rule {
        self.rule
    }
}

fn fields(command: CommandView<'_>) -> Result<JsonObject, Withheld> {
    let executable = selector(command)?;
    let mut options = Vec::new();
    let mut subcommands = Vec::new();
    let mut positionals = 0_u32;
    let mut first_operand = true;
    for word in command.words {
        if word.starts_with('-') {
            options.push(option(word, command));
        } else {
            let subcommand = first_operand && !path_candidate(word, command);
            first_operand = false;
            if subcommand {
                subcommands.push(word.clone());
            } else {
                positionals = positionals
                    .checked_add(1)
                    .ok_or(Withheld::Unrepresentable)?;
            }
        }
    }
    Ok(JsonObject::from_iter([
        ("name".into(), json!(command.names[2])),
        ("executable".into(), json!(executable)),
        (
            "effect".into(),
            json!(if runs_repository_code(command) {
                "execute"
            } else {
                "write"
            }),
        ),
        ("subcommands".into(), json!(subcommands)),
        ("options".into(), json!({"allow":options,"deny":[]})),
        (
            "positionals".into(),
            json!({"max":positionals,"paths":"worktree"}),
        ),
    ]))
}

fn selector(command: CommandView<'_>) -> Result<String, Withheld> {
    let Some(parts) = command.worktree_components else {
        return Ok(command.canonical.to_owned());
    };
    let parts = parts
        .iter()
        .map(|part| {
            if part.iter().any(|byte| matches!(byte, b'*' | b'?')) {
                return Err(Withheld::Unrepresentable);
            }
            std::str::from_utf8(part).map_err(|_| Withheld::Unrepresentable)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(format!("./{}", parts.join("/")))
}

fn option(word: &str, command: CommandView<'_>) -> String {
    word.split_once('=').map_or_else(|| word.to_owned(), |(name, value)| {
        let inside = command.arguments.iter().any(|fact| fact.value == value && matches!(fact.kind, CommandArgumentKind::Path(path) if path.worktree.is_some()));
        format!("{name}={}", if inside { "path" } else { "*" })
    })
}

fn path_candidate(word: &str, command: CommandView<'_>) -> bool {
    command.arguments.iter().any(|fact| {
        fact.value == word
            && matches!(
                fact.kind,
                CommandArgumentKind::Path(_) | CommandArgumentKind::Unavailable
            )
    })
}

fn preview(redactor: &Redactor, rule: &Rule) -> Result<String, Withheld> {
    let rule = serde_json::to_string_pretty(rule)?;
    // Prose wrapping prevents the screen from inspecting decoded JSON string values.
    if presentation_withheld(redactor, &rule) {
        return Err(Withheld::Preview);
    }
    let display = format!(
        "Save this rule for this repository?\n{rule}\nCommands remain unsandboxed and run with your access to files and the network."
    );
    if presentation_withheld(redactor, &display)
        || display.len() > MAX_INLINE_BYTES
        || serde_json::to_vec(&display)?.len().saturating_sub(2) > MAX_INLINE_BYTES
    {
        return Err(Withheld::Preview);
    }
    Ok(display)
}

#[cfg(test)]
mod tests;
