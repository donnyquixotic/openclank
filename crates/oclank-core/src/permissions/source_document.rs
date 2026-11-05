//! Source envelopes check bounded TOML syntax, versions and root keys before field decoding.

use toml::{Table, Value};

#[expect(
    missing_docs,
    reason = "Source, field and failure variants name plain data; types and methods are documented"
)]
mod types;
pub use types::{SourceEnvelopeError, SourceEnvelopeProblem, SourceField, SourceKind};

/// Raw bytes per current source, including comments and whitespace.
pub const MAX_POLICY_SOURCE_BYTES: usize = 1_048_576;

/// A checked document envelope whose root values still require complete field and semantic validation.
///
/// Parsing neither accepts a policy nor performs filesystem access, credential screening,
/// acknowledgements or durability. The original native observations remain the caller's obligation.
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
        let fields: Table = toml::from_str(text).map_err(|error: toml::de::Error| {
            fail(SourceEnvelopeProblem::Syntax {
                offset: error.span().map(|span| span.start),
            })
        })?;
        if matches!(kind, SourceKind::Global | SourceKind::Repository)
            && fields
                .keys()
                .any(|key| matches!(key.as_str(), "git" | "user_shell"))
        {
            return Err(fail(SourceEnvelopeProblem::UnsupportedSetting));
        }
        if kind != SourceKind::Project && fields.keys().any(|key| !allowed(kind, key)) {
            return Err(fail(SourceEnvelopeProblem::UnknownField));
        }
        match fields.get("version") {
            Some(Value::Integer(1)) => {}
            None if kind == SourceKind::Project => {}
            _ => return Err(fail(SourceEnvelopeProblem::Version)),
        }
        let mut ignored_project_keys = Vec::new();
        let fields = fields
            .into_iter()
            .filter_map(|(key, value)| {
                if allowed(kind, &key) {
                    Some((key, value))
                } else {
                    ignored_project_keys.push(key);
                    None
                }
            })
            .collect();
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
