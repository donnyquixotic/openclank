//! Source envelopes check bounded TOML syntax, versions and root keys before field decoding.

use toml::{Table, Value};

use super::MAX_POLICY_SOURCE_BYTES;

mod syntax;
#[expect(
    missing_docs,
    reason = "Source, field and failure variants name plain data; types and methods are documented"
)]
mod types;
pub use types::{SourceEnvelopeError, SourceEnvelopeProblem, SourceField, SourceKind};

/// A checked document envelope whose root values still require complete field and semantic validation.
///
/// Parsing neither accepts a policy nor performs filesystem access, credential screening,
/// acknowledgements or durability. Filesystem source selection and literal classification remain the caller's obligation.
pub struct SourceEnvelope {
    kind: SourceKind,
    fields: Table,
    ignored_project_keys: Vec<String>,
}

impl SourceEnvelope {
    /// Parses the entire bounded input and retains only permitted root fields.
    ///
    /// Absence returns `None`, preserving its distinction from present empty input.
    /// Global, Repository and Baseline require explicit version 1; Project permits omission.
    /// Structural score-80 preflight runs before recursive parsing, including ignored values.
    /// Well-formed deep input may therefore refuse for resources.
    ///
    /// # Errors
    ///
    /// Returns a safe typed failure without source snippets, input keys or chained parser errors.
    pub fn parse(
        kind: SourceKind,
        bytes: Option<&[u8]>,
    ) -> Result<Option<Self>, SourceEnvelopeError> {
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        let fail = |problem| SourceEnvelopeError { kind, problem };
        if bytes.len() > MAX_POLICY_SOURCE_BYTES {
            return Err(fail(SourceEnvelopeProblem::TooLarge));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| fail(SourceEnvelopeProblem::Encoding))?;
        let (fields, ignored_project_keys) = syntax::fields(text, kind).map_err(fail)?;
        match fields.get("version") {
            Some(Value::Integer(1)) => {}
            None if kind == SourceKind::Project => {}
            _ => return Err(fail(SourceEnvelopeProblem::Version)),
        }
        Ok(Some(Self {
            kind,
            fields,
            ignored_project_keys,
        }))
    }

    /// Reports the input kind without conferring authority on its retained values.
    #[must_use]
    pub const fn kind(&self) -> SourceKind {
        self.kind
    }

    /// Borrows a root value for the next structural decoding stage; absence is not a type default.
    #[must_use]
    pub fn get(&self, field: SourceField) -> Option<&Value> {
        self.fields.get(field.key())
    }

    /// Borrows ignored Project keys, never values, for bounded whole-message-screened warnings.
    ///
    /// These are untrusted decoded strings. The caller screens each complete warning and bounds
    /// it to 256 UTF-8 bytes after screening, once per distinct key per session.
    #[must_use]
    pub fn ignored_project_keys(&self) -> &[String] {
        &self.ignored_project_keys
    }
}

fn allowed(kind: SourceKind, key: &str) -> bool {
    match kind {
        SourceKind::Global | SourceKind::Repository => matches!(
            key,
            "version" | "rule" | "deny" | "protected_paths" | "secret_exclusions"
        ),
        SourceKind::Baseline | SourceKind::Project => {
            matches!(key, "version" | "deny" | "protected_paths" | "max_mode")
        }
    }
}

#[cfg(test)]
mod tests;

#[expect(
    missing_docs,
    reason = "Decoded source fields name plain data; types are documented"
)]
mod decoded;
mod fields;
pub use decoded::{
    RestrictionSourceFields, SourceFields, SourceFieldsError, SourceFieldsProblem, UserSourceFields,
};
pub use fields::DecodedSource;

mod credentials;
pub use credentials::{ScreenedSource, SourceScreenError};

mod protected;
pub use protected::SourceProtectionError;

mod commands;
pub use commands::{SourceCommandError, SourceCommandProblem};

#[expect(
    missing_docs,
    reason = "Projection fields and rule locations name plain data; types and methods are documented"
)]
mod projection;
pub use projection::{LiteralProjection, ProjectedSource, RuleLocation, SourceProjectionError};
