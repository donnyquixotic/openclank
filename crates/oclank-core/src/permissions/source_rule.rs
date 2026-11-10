//! Current rule decoding supplies complete structural defaults without native validation or authority.

use crate::record::JsonObject;
use serde_json::{Value, json};

#[expect(
    missing_docs,
    reason = "Schema fields and rejection names are self-describing; types and methods are documented"
)]
mod error;
mod fields;
use RuleSchemaField as Field;
use RuleSchemaProblem as Problem;
pub use error::{RuleSchemaError, RuleSchemaField, RuleSchemaProblem};
use fields::{boolean, integer, list, member, object, text, unknown};

/// A complete structurally checked allow rule, retaining supplied strings and array order.
///
/// Credentials, native selectors, matcher semantics and policy bounds remain required before
/// constructing current authority. Historical record decoding does not use this type.
pub struct ParsedAllowRule(JsonObject);

impl ParsedAllowRule {
    /// Checks today's allow schema and materializes every permitted omitted constraint.
    ///
    /// # Errors
    ///
    /// Returns a typed location and rejection without retaining input text or unknown keys.
    pub fn decode(mut fields: JsonObject) -> Result<Self, RuleSchemaError> {
        unknown(
            &fields,
            &[
                "name",
                "executable",
                "effect",
                "subcommands",
                "options",
                "positionals",
                "network",
                "local_ipc",
                "cache_roots",
                "env",
                "timeout_s",
            ],
            None,
        )?;
        text(member(&fields, "name", Field::Name)?, Field::Name, 1, 256)?;
        text(
            member(&fields, "executable", Field::Executable)?,
            Field::Executable,
            1,
            4096,
        )?;
        let effect = text(
            member(&fields, "effect", Field::Effect)?,
            Field::Effect,
            1,
            4096,
        )?;
        match effect {
            "read" => {
                for (name, field) in [
                    ("network", Field::Network),
                    ("local_ipc", Field::LocalIpc),
                    ("cache_roots", Field::CacheRoots),
                ] {
                    if fields.contains_key(name) {
                        return Err(RuleSchemaError::new(Some(field), Problem::ForbiddenField));
                    }
                }
            }
            "write" | "execute" => execution(&mut fields)?,
            _ => return Err(RuleSchemaError::new(Some(Field::Effect), Problem::Range)),
        }
        list(&mut fields, "subcommands", Field::Subcommands)?;
        options(&mut fields)?;
        positionals(&mut fields)?;
        environment(&mut fields)?;
        integer(&mut fields, "timeout_s", Field::Timeout, 300, 1)?;
        Ok(Self(fields))
    }

    /// Borrows complete structural fields; this is neither a validated selector nor an active rule.
    #[must_use]
    pub const fn fields(&self) -> &JsonObject {
        &self.0
    }

    /// Transfers complete structural fields for fresh projection.
    pub(crate) fn into_fields(self) -> JsonObject {
        self.0
    }
}

/// A structurally checked deny, preserving omission of its unconditional argument predicate.
///
/// It supplies no launch settings and still requires current credential and matcher validation.
pub struct ParsedDenyRule(JsonObject);

impl ParsedDenyRule {
    /// Checks the exact deny schema while preserving every supplied array and duplicate.
    ///
    /// # Errors
    ///
    /// Returns a safe typed rejection for unknown, missing, mistyped or invalid fields.
    pub fn decode(mut fields: JsonObject) -> Result<Self, RuleSchemaError> {
        unknown(
            &fields,
            &["name", "executable", "subcommands", "any_arg"],
            None,
        )?;
        text(member(&fields, "name", Field::Name)?, Field::Name, 1, 256)?;
        text(
            member(&fields, "executable", Field::Executable)?,
            Field::Executable,
            1,
            4096,
        )?;
        list(&mut fields, "subcommands", Field::Subcommands)?;
        if fields.contains_key("any_arg") {
            list(&mut fields, "any_arg", Field::AnyArg)?;
        }
        Ok(Self(fields))
    }

    /// Borrows the structural predicate without resolving an executable or changing its text.
    #[must_use]
    pub const fn fields(&self) -> &JsonObject {
        &self.0
    }

    /// Transfers complete structural fields for fresh projection.
    pub(crate) fn into_fields(self) -> JsonObject {
        self.0
    }
}

fn options(fields: &mut JsonObject) -> Result<(), RuleSchemaError> {
    let options = object(fields, "options", Field::Options)?;
    unknown(options, &["allow", "deny"], Some(Field::Options))?;
    list(options, "allow", Field::OptionsAllow)?;
    list(options, "deny", Field::OptionsDeny)
}

fn positionals(fields: &mut JsonObject) -> Result<(), RuleSchemaError> {
    let positionals = object(fields, "positionals", Field::Positionals)?;
    unknown(positionals, &["max", "paths"], Some(Field::Positionals))?;
    integer(positionals, "max", Field::PositionalMax, 0, 0)?;
    let paths = positionals.entry("paths").or_insert_with(|| json!("none"));
    match text(paths, Field::PositionalPaths, 1, 4096)? {
        "none" | "worktree" | "declared" => Ok(()),
        _ => Err(RuleSchemaError::new(
            Some(Field::PositionalPaths),
            Problem::Range,
        )),
    }
}

fn environment(fields: &mut JsonObject) -> Result<(), RuleSchemaError> {
    let env = object(fields, "env", Field::Env)?;
    unknown(env, &["pass"], Some(Field::Env))?;
    list(env, "pass", Field::EnvPass)?;
    let values = member(env, "pass", Field::EnvPass)?
        .as_array()
        .ok_or_else(|| RuleSchemaError::new(Some(Field::EnvPass), Problem::Type))?;
    for (index, value) in values.iter().enumerate() {
        let name = text(value, Field::EnvPass, 1, 256).map_err(|error| error.at(index))?;
        let valid = name.as_bytes().split_first().is_some_and(|(first, rest)| {
            (*first == b'_' || first.is_ascii_alphabetic())
                && rest
                    .iter()
                    .all(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
        });
        if !valid {
            return Err(RuleSchemaError::new(Some(Field::EnvPass), Problem::Text).at(index));
        }
    }
    Ok(())
}

fn execution(fields: &mut JsonObject) -> Result<(), RuleSchemaError> {
    let network = boolean(fields, "network", Field::Network)?;
    let local_ipc = boolean(fields, "local_ipc", Field::LocalIpc)?;
    if local_ipc && !network {
        return Err(RuleSchemaError::new(
            Some(Field::LocalIpc),
            Problem::InvalidCombination,
        ));
    }
    list(fields, "cache_roots", Field::CacheRoots)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod allow_tests;
