//! Whole-source command grammar validation preserves screened fields without binding executables.

use serde_json::Value;

use super::{ScreenedSource, SourceField, SourceFields, SourceKind};
use crate::permissions::{
    CommandOptions, CommandSelector, CommandSelectorError, OptionDeclarationError,
};
use crate::record::JsonObject;

/// A source rule's fixed semantic failure, without rejected names or values.
#[derive(Debug, thiserror::Error)]
pub enum SourceCommandProblem {
    /// The prior structural representation cannot supply a required field.
    #[error("the command rule lacks its checked structural fields")]
    Structure,
    /// No existence or native identity is inferred from a selector's syntax.
    #[error("invalid executable selector: {0}")]
    Selector(#[from] CommandSelectorError),
    /// Worktree code may only be allowed with the execute effect.
    #[error("a worktree command allow requires the execute effect")]
    WorktreeEffect,
    /// Declared roots require a separate isolation consumer before support.
    #[error("nonempty command cache roots are unsupported")]
    UnsupportedCacheRoots,
    /// The nested cause contains only a list, numeric index and fixed condition.
    #[error("invalid command options: {0}")]
    Options(#[from] OptionDeclarationError),
}

/// A whole-source refusal at an original rule position.
#[expect(
    missing_docs,
    reason = "source family, field and zero-based index locate the rule"
)]
#[derive(Debug, thiserror::Error)]
#[error("{kind:?} source {field:?} item {index}: {problem}")]
pub struct SourceCommandError {
    pub kind: SourceKind,
    pub field: SourceField,
    pub index: usize,
    #[source]
    pub problem: SourceCommandProblem,
}

impl ScreenedSource {
    /// Validates every allow and deny against the supported command grammar.
    ///
    /// No rule is omitted or rewritten. Baseline denies are checked as comparison evidence;
    /// this does not turn them into active restrictions. Native selector binding, normalized
    /// credential checks, policy bounds, acknowledgements and durability remain required.
    ///
    /// # Errors
    ///
    /// Refuses the complete source for an invalid selector, non-execute worktree allow,
    /// nonempty cache roots or ambiguous options, identifying only fixed locations and causes.
    pub fn validate_command_rules(&self) -> Result<(), SourceCommandError> {
        let decoded = self.decoded();
        let check = |field, index, problem| SourceCommandError {
            kind: decoded.kind(),
            field,
            index,
            problem,
        };
        let deny = match decoded.fields() {
            SourceFields::User(fields) => {
                for (index, rule) in fields.rules.iter().enumerate() {
                    validate_allow(rule.fields())
                        .map_err(|problem| check(SourceField::Rule, index, problem))?;
                }
                &fields.deny
            }
            SourceFields::Restrictions(fields) => &fields.deny,
        };
        for (index, rule) in deny.iter().enumerate() {
            selector(rule.fields()).map_err(|problem| check(SourceField::Deny, index, problem))?;
        }
        Ok(())
    }
}

fn selector(fields: &JsonObject) -> Result<CommandSelector<'_>, SourceCommandProblem> {
    let executable = fields
        .get("executable")
        .and_then(Value::as_str)
        .ok_or(SourceCommandProblem::Structure)?;
    Ok(CommandSelector::compile(executable)?)
}

fn validate_allow(fields: &JsonObject) -> Result<(), SourceCommandProblem> {
    if matches!(selector(fields)?, CommandSelector::Worktree(_))
        && fields.get("effect").and_then(Value::as_str) != Some("execute")
    {
        return Err(SourceCommandProblem::WorktreeEffect);
    }
    if fields
        .get("cache_roots")
        .and_then(Value::as_array)
        .is_some_and(|roots| !roots.is_empty())
    {
        return Err(SourceCommandProblem::UnsupportedCacheRoots);
    }
    let options = fields
        .get("options")
        .and_then(Value::as_object)
        .ok_or(SourceCommandProblem::Structure)?;
    let allow = texts(options.get("allow"))?;
    let deny = texts(options.get("deny"))?;
    CommandOptions::compile_texts(allow, deny)?;
    Ok(())
}

fn texts(value: Option<&Value>) -> Result<Vec<&str>, SourceCommandProblem> {
    value
        .and_then(Value::as_array)
        .ok_or(SourceCommandProblem::Structure)?
        .iter()
        .map(|value| value.as_str().ok_or(SourceCommandProblem::Structure))
        .collect()
}

#[cfg(test)]
mod tests;
