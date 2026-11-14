//! Current source projections own compiled command predicates independently of recorded policy JSON.

use serde_json::Value;

use super::{
    CommandOptions, CommandSelector, ProjectedSource, RuleLocation, SourceCommandError,
    SourceCommandProblem, SourceField, SourceKind,
};
use crate::record::JsonObject;

/// A source allow's declared effect; it grants nothing before command admission.
pub enum CommandEffect {
    Read,
    Write,
    Execute,
}

/// The source's path predicate for positional operands.
pub enum CommandPaths {
    None,
    Worktree,
    Declared,
}

/// One current allow, with option syntax compiled before its source pass is released.
pub struct CommandAllow {
    /// Absolute position in the published `rules` list, including inactive rows.
    pub index: u32,
    /// None means that the source pass classified this literal as absent.
    pub selector: Option<CommandSelector<'static>>,
    pub effect: CommandEffect,
    pub options: CommandOptions<'static>,
    pub subcommands: Vec<String>,
    pub max_positionals: u32,
    pub positional_paths: CommandPaths,
    pub env_pass: Vec<String>,
    pub timeout_s: u64,
    pub network: bool,
    pub local_ipc: bool,
}

/// One current deny, independent of any allow's argument declarations.
pub struct CommandDeny {
    /// Absolute position after the code-owned floor and earlier source rows.
    pub index: u32,
    /// None means that the source pass classified this literal as absent.
    pub selector: Option<CommandSelector<'static>>,
    pub subcommands: Vec<String>,
    pub any_arg: Option<Vec<String>>,
}

/// Compiled current-source commands, separate from historical record decoding.
#[derive(Default)]
pub struct CommandRules {
    allows: Vec<CommandAllow>,
    repository_allows: usize,
    denies: Vec<CommandDeny>,
}

impl CommandRules {
    /// Compiles only this load's projected sources, preserving published list positions.
    ///
    /// Repository allows precede Global allows; denies follow the code-owned floor in
    /// Global, Repository, Project order. Baseline evidence is never current authority.
    ///
    /// # Errors
    ///
    /// Returns a fixed source location and grammar failure without any partial command set.
    pub fn from_sources(
        global: Option<&ProjectedSource>,
        repository: Option<&ProjectedSource>,
        project: Option<&ProjectedSource>,
    ) -> Result<Self, SourceCommandError> {
        for (source, kind) in [
            (global, SourceKind::Global),
            (repository, SourceKind::Repository),
            (project, SourceKind::Project),
        ] {
            if let Some(source) = source
                && source.kind != kind
            {
                return Err(error(
                    source,
                    SourceField::Rule,
                    0,
                    SourceCommandProblem::Structure,
                ));
            }
        }
        let mut result = Self::default();
        for source in [repository, global].into_iter().flatten() {
            for (index, rule) in source.rules.iter().enumerate() {
                let compiled = allow(
                    &rule.0,
                    result.allows.len(),
                    active(source, SourceField::Rule, index),
                )
                .map_err(|problem| error(source, SourceField::Rule, index, problem))?;
                result.allows.push(compiled);
            }
            if source.kind == SourceKind::Repository {
                result.repository_allows = result.allows.len();
            }
        }
        for source in [global, repository, project].into_iter().flatten() {
            for (index, rule) in source.deny.iter().enumerate() {
                let compiled = deny(
                    &rule.0,
                    super::builtin::deny_floor_len() + result.denies.len(),
                    active(source, SourceField::Deny, index),
                )
                .map_err(|problem| error(source, SourceField::Deny, index, problem))?;
                result.denies.push(compiled);
            }
        }
        Ok(result)
    }

    /// Borrows only the Repository prefix established by this actual source pass.
    #[must_use]
    pub fn repository_allows(&self) -> &[CommandAllow] {
        &self.allows[..self.repository_allows]
    }

    /// Borrows current allows in their absolute recorded order.
    #[must_use]
    pub fn allows(&self) -> &[CommandAllow] {
        &self.allows
    }

    /// Borrows current user denies, retaining positions after the code-owned floor.
    #[must_use]
    pub fn denies(&self) -> &[CommandDeny] {
        &self.denies
    }
}

fn active(source: &ProjectedSource, field: SourceField, index: usize) -> bool {
    !source.inactive.contains(&RuleLocation { field, index })
}

fn selector(
    fields: &JsonObject,
    active: bool,
) -> Result<Option<CommandSelector<'static>>, SourceCommandProblem> {
    let selector = CommandSelector::compile(text(fields.get("executable"))?)?;
    Ok(active.then(|| selector.into_owned()))
}

fn allow(
    fields: &JsonObject,
    index: usize,
    active: bool,
) -> Result<CommandAllow, SourceCommandProblem> {
    let selector = selector(fields, active)?;
    let effect = match text(fields.get("effect"))? {
        "read" => CommandEffect::Read,
        "write" => CommandEffect::Write,
        "execute" => CommandEffect::Execute,
        _ => return Err(SourceCommandProblem::Structure),
    };
    if matches!(selector, Some(CommandSelector::Worktree(_)))
        && !matches!(effect, CommandEffect::Execute)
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
    let options = object(fields.get("options"))?;
    let options =
        CommandOptions::compile_texts(texts(options.get("allow"))?, texts(options.get("deny"))?)?
            .into_owned();
    let positionals = object(fields.get("positionals"))?;
    let positional_paths = match text(positionals.get("paths"))? {
        "none" => CommandPaths::None,
        "worktree" => CommandPaths::Worktree,
        "declared" => CommandPaths::Declared,
        _ => return Err(SourceCommandProblem::Structure),
    };
    Ok(CommandAllow {
        index: u32::try_from(index).map_err(|_| SourceCommandProblem::Structure)?,
        selector,
        effect,
        options,
        subcommands: strings(fields.get("subcommands"))?,
        max_positionals: u32::try_from(number(positionals.get("max"))?)
            .map_err(|_| SourceCommandProblem::Structure)?,
        positional_paths,
        env_pass: strings(object(fields.get("env"))?.get("pass"))?,
        timeout_s: number(fields.get("timeout_s"))?,
        network: fields.get("network").map_or(Ok(false), boolean)?,
        local_ipc: fields.get("local_ipc").map_or(Ok(false), boolean)?,
    })
}

fn deny(
    fields: &JsonObject,
    index: usize,
    active: bool,
) -> Result<CommandDeny, SourceCommandProblem> {
    Ok(CommandDeny {
        index: u32::try_from(index).map_err(|_| SourceCommandProblem::Structure)?,
        selector: selector(fields, active)?,
        subcommands: strings(fields.get("subcommands"))?,
        any_arg: fields
            .get("any_arg")
            .map(|value| strings(Some(value)))
            .transpose()?,
    })
}

const fn error(
    source: &ProjectedSource,
    field: SourceField,
    index: usize,
    problem: SourceCommandProblem,
) -> SourceCommandError {
    SourceCommandError {
        kind: source.kind,
        field,
        index,
        problem,
    }
}

fn text(value: Option<&Value>) -> Result<&str, SourceCommandProblem> {
    value
        .and_then(Value::as_str)
        .ok_or(SourceCommandProblem::Structure)
}

fn object(value: Option<&Value>) -> Result<&JsonObject, SourceCommandProblem> {
    value
        .and_then(Value::as_object)
        .ok_or(SourceCommandProblem::Structure)
}

fn number(value: Option<&Value>) -> Result<u64, SourceCommandProblem> {
    value
        .and_then(Value::as_u64)
        .ok_or(SourceCommandProblem::Structure)
}

fn boolean(value: &Value) -> Result<bool, SourceCommandProblem> {
    value.as_bool().ok_or(SourceCommandProblem::Structure)
}

fn texts(value: Option<&Value>) -> Result<Vec<&str>, SourceCommandProblem> {
    value
        .and_then(Value::as_array)
        .ok_or(SourceCommandProblem::Structure)?
        .iter()
        .map(|value| text(Some(value)))
        .collect()
}

fn strings(value: Option<&Value>) -> Result<Vec<String>, SourceCommandProblem> {
    Ok(texts(value)?.into_iter().map(str::to_owned).collect())
}

#[cfg(test)]
mod tests;
