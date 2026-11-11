//! Generated documents are reparsed and compared exactly without repeating native classification.

use oclank_core::permissions::{
    ProjectedSource, SourceEnvelope, SourceFields, SourceKind, SourceProjectionError,
};
use oclank_core::record::Rule;
use oclank_core::redact::Redactor;
use serde::Serialize;

use crate::policy_sources::{LoadError, literal};

pub(crate) use oclank_core::permissions::source_load::{Acknowledgement, Relaxation, Restrictions};

#[derive(Debug, thiserror::Error)]
pub(crate) enum DocumentError {
    #[error("policy document cannot be encoded")]
    Encoding,
    #[error("generated policy document changed its validated projection")]
    Mismatch,
    #[error(transparent)]
    Load(#[from] LoadError),
}

#[derive(Serialize)]
struct UserDocument<'a> {
    version: u8,
    rule: &'a [Rule],
    deny: &'a [Rule],
    protected_paths: &'a [String],
    secret_exclusions: Vec<&'a str>,
}

#[derive(Serialize)]
struct BaselineDocument<'a> {
    version: u8,
    #[serde(flatten)]
    restrictions: &'a Restrictions,
}

pub(super) fn repository(
    source: &ProjectedSource,
    redactor: &Redactor,
) -> Result<String, DocumentError> {
    let secret_exclusions = source
        .secret_exclusions
        .as_ref()
        .map_or_else(Vec::new, |set| {
            set.as_slice()
                .iter()
                .map(oclank_core::permissions::SecretPattern::as_str)
                .collect()
        });
    let text = toml::to_string(&UserDocument {
        version: 1,
        rule: &source.rules,
        deny: &source.deny,
        protected_paths: &source.protected_paths,
        secret_exclusions,
    })
    .map_err(|_| DocumentError::Encoding)?;
    round_trip(text.as_bytes(), Expected::Repository(source), redactor)?;
    Ok(text)
}

pub(super) fn baseline(
    target: &Restrictions,
    redactor: &Redactor,
) -> Result<String, DocumentError> {
    let text = toml::to_string(&BaselineDocument {
        version: 1,
        restrictions: target,
    })
    .map_err(|_| DocumentError::Encoding)?;
    round_trip(text.as_bytes(), Expected::Baseline(target), redactor)?;
    Ok(text)
}

enum Expected<'a> {
    Repository(&'a ProjectedSource),
    Baseline(&'a Restrictions),
}

fn round_trip(
    bytes: &[u8],
    expected: Expected<'_>,
    redactor: &Redactor,
) -> Result<(), DocumentError> {
    let kind = match expected {
        Expected::Repository(_) => SourceKind::Repository,
        Expected::Baseline(_) => SourceKind::Baseline,
    };
    let source = SourceEnvelope::parse(kind, Some(bytes))
        .map_err(LoadError::from)?
        .ok_or(DocumentError::Mismatch)?
        .decode()
        .map_err(LoadError::from)?
        .screen_credentials(redactor)
        .map_err(LoadError::from)?;
    source.validate_command_rules().map_err(|error| {
        LoadError::Projection(SourceProjectionError::<literal::LiteralError>::Commands(
            error,
        ))
    })?;
    source.compile_protected_paths().map_err(|error| {
        LoadError::Projection(SourceProjectionError::<literal::LiteralError>::Protection(
            error,
        ))
    })?;
    let same = match (source.decoded().fields(), expected) {
        (SourceFields::User(fields), Expected::Repository(expected)) => {
            fields
                .rules
                .iter()
                .map(oclank_core::permissions::ParsedAllowRule::fields)
                .eq(expected.rules.iter().map(|rule| &rule.0))
                && fields
                    .deny
                    .iter()
                    .map(oclank_core::permissions::ParsedDenyRule::fields)
                    .eq(expected.deny.iter().map(|rule| &rule.0))
                && fields.protected_paths == expected.protected_paths
                && source.user_exclusions() == expected.secret_exclusions.as_ref()
        }
        (SourceFields::Restrictions(fields), Expected::Baseline(expected)) => {
            fields
                .deny
                .iter()
                .map(oclank_core::permissions::ParsedDenyRule::fields)
                .eq(expected.deny.iter().map(|rule| &rule.0))
                && fields.protected_paths == expected.protected_paths
                && fields.max_mode == expected.max_mode
        }
        (SourceFields::User(_), Expected::Baseline(_))
        | (SourceFields::Restrictions(_), Expected::Repository(_)) => false,
    };
    if same {
        Ok(())
    } else {
        Err(DocumentError::Mismatch)
    }
}

#[cfg(test)]
mod tests;
