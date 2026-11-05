//! Current deny decoding supplies structural defaults without native validation or authority.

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
use fields::{list, member, text, unknown};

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
}

#[cfg(test)]
mod tests;
