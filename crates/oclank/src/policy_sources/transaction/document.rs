//! Generated documents are reparsed and compared exactly without repeating native classification.

use std::collections::HashSet;

use oclank_core::permissions::{
    ProjectedSource, SourceEnvelope, SourceFields, SourceKind, SourceProjectionError,
};
use oclank_core::record::{JsonObject, PermissionMode, Rule};
use oclank_core::redact::Redactor;
use serde::Serialize;

use crate::policy_sources::{LoadError, literal, validate};

/// A Project or Baseline's complete normalized restriction projection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Restrictions {
    pub(crate) deny: Vec<Rule>,
    pub(crate) protected_paths: Vec<String>,
    pub(crate) max_mode: PermissionMode,
}

impl Restrictions {
    /// Copies validated comparison evidence; missing sources have the empty projection.
    pub(crate) fn from_source(source: Option<&ProjectedSource>) -> Self {
        source.map_or_else(
            || Self {
                deny: Vec::new(),
                protected_paths: Vec::new(),
                max_mode: PermissionMode::FullAuto,
            },
            |source| Self {
                deny: source.deny.clone(),
                protected_paths: source.protected_paths.clone(),
                max_mode: source.max_mode,
            },
        )
    }

    fn source(&self) -> ProjectedSource {
        ProjectedSource {
            kind: SourceKind::Baseline,
            rules: Vec::new(),
            deny: self.deny.clone(),
            protected_paths: self.protected_paths.clone(),
            max_mode: self.max_mode,
            secret_exclusions: None,
            ignored_project_keys: Vec::new(),
            inactive: Vec::new(),
        }
    }
}

/// Exact lost members and cap, independent of duplicate counts and display ordering.
#[derive(Clone, Debug)]
pub(crate) struct Relaxation {
    pub(crate) deny: Vec<Rule>,
    pub(crate) protected_paths: Vec<String>,
    pub(crate) max_mode: Option<PermissionMode>,
}

impl Relaxation {
    /// Finds removals by complete equality and a raised cap, without inferring glob coverage.
    pub(crate) fn between(old: &Restrictions, new: &Restrictions) -> Self {
        let remaining: HashSet<_> = new.deny.iter().map(|rule| &rule.0).collect();
        let mut seen = HashSet::new();
        let deny = old
            .deny
            .iter()
            .filter(|rule| !remaining.contains(&rule.0) && seen.insert(&rule.0))
            .cloned()
            .collect();
        let remaining: HashSet<_> = new.protected_paths.iter().collect();
        let mut seen = HashSet::new();
        let protected_paths = old
            .protected_paths
            .iter()
            .filter(|path| !remaining.contains(path) && seen.insert(*path))
            .cloned()
            .collect();
        Self {
            deny,
            protected_paths,
            max_mode: (validate::rank(new.max_mode) > validate::rank(old.max_mode))
                .then_some(old.max_mode),
        }
    }
    pub(crate) const fn is_empty(&self) -> bool {
        self.deny.is_empty() && self.protected_paths.is_empty() && self.max_mode.is_none()
    }
}

impl PartialEq for Relaxation {
    fn eq(&self, other: &Self) -> bool {
        self.max_mode == other.max_mode
            && self.deny.iter().map(|rule| &rule.0).collect::<HashSet<_>>()
                == other
                    .deny
                    .iter()
                    .map(|rule| &rule.0)
                    .collect::<HashSet<_>>()
            && self.protected_paths.iter().collect::<HashSet<_>>()
                == other.protected_paths.iter().collect::<HashSet<_>>()
    }
}
impl Eq for Relaxation {}

/// A transient answer matched to both what was lost and the complete displayed target.
pub(crate) struct Acknowledgement {
    loss: Relaxation,
    target: Restrictions,
}

impl Acknowledgement {
    /// Captures the exact comparison answered by the user; never serialized or persisted.
    pub(crate) const fn new(loss: Relaxation, target: Restrictions) -> Self {
        Self { loss, target }
    }
    pub(super) fn matches(&self, loss: &Relaxation, target: &Restrictions) -> bool {
        self.loss == *loss && self.target == *target
    }
}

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

#[derive(Serialize)]
struct Proposal<'a> {
    version: u8,
    rule: [&'a JsonObject; 1],
}

pub(super) fn proposed(fields: &JsonObject) -> Result<String, DocumentError> {
    toml::to_string(&Proposal {
        version: 1,
        rule: [fields],
    })
    .map_err(|_| DocumentError::Encoding)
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
    round_trip(SourceKind::Repository, text.as_bytes(), source, redactor)?;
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
    round_trip(
        SourceKind::Baseline,
        text.as_bytes(),
        &target.source(),
        redactor,
    )?;
    Ok(text)
}

fn round_trip(
    kind: SourceKind,
    bytes: &[u8],
    expected: &ProjectedSource,
    redactor: &Redactor,
) -> Result<(), DocumentError> {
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
    let same = match source.decoded().fields() {
        SourceFields::User(fields) => {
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
        SourceFields::Restrictions(fields) => {
            expected.rules.is_empty()
                && fields
                    .deny
                    .iter()
                    .map(oclank_core::permissions::ParsedDenyRule::fields)
                    .eq(expected.deny.iter().map(|rule| &rule.0))
                && fields.protected_paths == expected.protected_paths
                && fields.max_mode == expected.max_mode
        }
    };
    if same {
        Ok(())
    } else {
        Err(DocumentError::Mismatch)
    }
}

#[cfg(test)]
mod tests;
