//! Commands receive one immutable allowlisted environment and the hash of its exact map.

use std::collections::{BTreeMap, btree_map::Entry};
use std::ffi::{OsStr, OsString};
use std::path::Path;

use oclank_core::record::ContentHash;

use super::SearchPath;

const PASSTHROUGH: [&str; 12] = [
    "TZ",
    "CARGO_TERM_COLOR",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "NODE_ENV",
    "PYTHONDONTWRITEBYTECODE",
    "PYTHONUNBUFFERED",
    "CI",
    "FORCE_COLOR",
    "TMPDIR",
    "TMP",
    "TEMP",
];

/// Class-only failures never retain native names, values or the supplied home.
#[derive(Debug, thiserror::Error)]
pub(crate) enum EnvironmentError {
    #[error("command environment requires a valid absolute home")]
    Home,
    #[error("command environment pass names must be ASCII variable names of at most 256 bytes")]
    PassName,
    #[error("a selected command environment value is not UTF-8 or contains NUL")]
    Value,
    #[error("the native snapshot repeats a selected command environment key")]
    Duplicate,
    #[error("command environment encoding failed")]
    Encoding(#[from] serde_json::Error),
}

/// The exact process environment and its compact sorted JSON hash remain inseparable.
pub(crate) struct BuiltEnvironment {
    variables: BTreeMap<String, String>,
    hash: ContentHash,
}

impl BuiltEnvironment {
    /// Builds from retained native inputs; pass names must come from the selected current rule.
    ///
    /// Home is required, absolute, UTF-8 and NUL-free; its spelling is retained. Fixed keys and
    /// forbidden families outrank pass selection. Selected native keys must be unique, with
    /// UTF-8, NUL-free values; empty values are retained. No native lookup is performed.
    ///
    /// An empty pass list serves a yes/default decision. Structural name validation grants no
    /// authority, and this producer never obtains names from recorded policy data.
    ///
    /// # Errors
    ///
    /// Refuses invalid home/pass names, selected representation failures, duplicate selected keys
    /// or encoding failure. Ignored entries cannot cause value or duplicate failures.
    pub(crate) fn new(
        snapshot: &[(OsString, OsString)],
        home: Option<&Path>,
        search: &SearchPath,
        pass: &[String],
    ) -> Result<Self, EnvironmentError> {
        if !pass.iter().all(|name| valid_name(name)) {
            return Err(EnvironmentError::PassName);
        }
        Self::selected(fixed_variables(home, search)?, snapshot, pass)
    }

    /// Selects a rule's extra names from the same retained snapshot, preserving the fixed map.
    pub(crate) fn with_pass(
        &self,
        snapshot: &[(OsString, OsString)],
        pass: &[String],
    ) -> Result<Self, EnvironmentError> {
        if !pass.iter().all(|name| valid_name(name)) {
            return Err(EnvironmentError::PassName);
        }
        let fixed = self
            .variables
            .iter()
            .filter(|(name, _)| {
                matches!(
                    name.as_str(),
                    "PATH" | "HOME" | "LANG" | "LC_ALL" | "TERM" | "NO_COLOR"
                )
            })
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        Self::selected(fixed, snapshot, pass)
    }

    fn selected(
        mut variables: BTreeMap<String, String>,
        snapshot: &[(OsString, OsString)],
        pass: &[String],
    ) -> Result<Self, EnvironmentError> {
        for (name, value) in snapshot {
            let Some(name) = name.to_str().filter(|name| selected(name, pass)) else {
                continue;
            };
            match variables.entry(name.to_owned()) {
                Entry::Vacant(entry) => {
                    entry.insert(value_text(value)?.to_owned());
                }
                Entry::Occupied(_) => return Err(EnvironmentError::Duplicate),
            }
        }
        let hash = ContentHash::of(&serde_json::to_vec(&variables)?);
        Ok(Self { variables, hash })
    }

    /// The exact map supplied to the process, without access to mutate its hashed values.
    pub(crate) const fn variables(&self) -> &BTreeMap<String, String> {
        &self.variables
    }

    /// BLAKE3 of the effective map's sorted compact JSON, without policy metadata.
    pub(crate) const fn hash(&self) -> &ContentHash {
        &self.hash
    }
}

/// Builds the common host-fixed values before shell and remote Git apply separate projections.
///
/// # Errors
/// Refuses absent, relative, non-UTF-8 or NUL-containing HOME, or retained search directories
/// whose spellings are not UTF-8 or contain NUL.
pub(crate) fn fixed_variables(
    home: Option<&Path>,
    search: &SearchPath,
) -> Result<BTreeMap<String, String>, EnvironmentError> {
    Ok([
        ("PATH", search_path(search)?),
        ("HOME", home_text(home)?.to_owned()),
        ("LANG", "C.UTF-8".to_owned()),
        ("LC_ALL", "C.UTF-8".to_owned()),
        ("TERM", "dumb".to_owned()),
        ("NO_COLOR", "1".to_owned()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect())
}

fn home_text(home: Option<&Path>) -> Result<&str, EnvironmentError> {
    home.filter(|path| path.is_absolute())
        .and_then(Path::to_str)
        .filter(|text| !text.as_bytes().contains(&0))
        .ok_or(EnvironmentError::Home)
}

fn search_path(search: &SearchPath) -> Result<String, EnvironmentError> {
    search
        .directories
        .iter()
        .map(|path| value_text(path.as_os_str()))
        .collect::<Result<Vec<_>, _>>()
        .map(|paths| paths.join(":"))
}

fn value_text(value: &OsStr) -> Result<&str, EnvironmentError> {
    value
        .to_str()
        .filter(|text| !text.as_bytes().contains(&0))
        .ok_or(EnvironmentError::Value)
}

fn valid_name(name: &str) -> bool {
    name.len() <= 256
        && name.as_bytes().split_first().is_some_and(|(first, rest)| {
            (*first == b'_' || first.is_ascii_alphabetic())
                && rest
                    .iter()
                    .all(|byte| *byte == b'_' || byte.is_ascii_alphanumeric())
        })
}

fn selected(name: &str, pass: &[String]) -> bool {
    !matches!(
        name,
        "PATH"
            | "HOME"
            | "LANG"
            | "LC_ALL"
            | "TERM"
            | "NO_COLOR"
            | "GIT_DIR"
            | "GIT_WORK_TREE"
            | "CARGO_TARGET_DIR"
    ) && !forbidden(name)
        && (PASSTHROUGH.contains(&name) || pass.iter().any(|entry| entry == name))
}

fn forbidden(name: &str) -> bool {
    [
        "AWS_",
        "AZURE_",
        "GOOGLE_",
        "GCLOUD_",
        "GITHUB_",
        "GH_",
        "GITLAB_",
        "OPENAI_",
        "ANTHROPIC_",
        "OPENROUTER_",
        "OCLANK_",
        "TWINE_",
        "UV_INDEX_",
        "GIT_",
        "SSL_CERT_",
        "LD_",
        "DYLD_",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
        || ["_TOKEN", "_SECRET", "_API_KEY", "_PASSWORD"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
        || matches!(
            name,
            "SSH_AUTH_SOCK"
                | "SSH_AGENT_PID"
                | "GPG_AGENT_INFO"
                | "GNUPGHOME"
                | "HTTP_PROXY"
                | "HTTPS_PROXY"
                | "ALL_PROXY"
                | "NO_PROXY"
                | "CURL_CA_BUNDLE"
                | "REQUESTS_CA_BUNDLE"
                | "SSLKEYLOGFILE"
        )
}

#[cfg(test)]
mod tests;
