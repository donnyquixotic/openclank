//! The user's configuration, `config.toml` in the configuration directory:
//! the session's model, the endpoints setup made, and model entries that
//! extend the catalog. No key is ever in it; an endpoint says where its key
//! is kept. `OCLANK_MODEL` overrides the model.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};

use oclank_core::provider::{EndpointId, ModelRef, NotModelRef, Protocol};
use oclank_core::redact::Redactor;
use oclank_providers::Echo;
use oclank_providers::catalog::{CatalogEntry, CatalogError, is_endpoint_id};
use oclank_providers::http::Credential;
use oclank_providers::openai::{Dialect, Endpoint};
use serde::Deserialize;

/// The file's name in the configuration directory.
pub(crate) const FILE: &str = "config.toml";

/// The endpoint that is built in and cannot be configured: the offline
/// echo, which needs no network and no key.
pub(crate) const BUILT_IN: &str = Echo::ENDPOINT;

/// The largest configuration read, in bytes.
const MAX_BYTES: u64 = 256 * 1024;

/// The configuration as the file states it, checked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Config {
    /// `None` until setup picks one.
    pub(crate) model: Option<ModelRef>,
    pub(crate) endpoints: BTreeMap<EndpointId, EndpointConfig>,
    /// Entries that replace or extend the catalog's.
    pub(crate) models: Vec<CatalogEntry>,
}

/// An endpoint as the configuration describes it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EndpointConfig {
    pub(crate) protocol: Protocol,
    pub(crate) base_url: String,
    /// `None` for a server that takes no key.
    pub(crate) key: Option<KeySource>,
    #[serde(default)]
    pub(crate) allow_local: bool,
    #[serde(default)]
    pub(crate) dialect: Dialect,
}

impl EndpointConfig {
    /// The adapter's description of this endpoint, named `id`, sending
    /// `credential`.
    pub(crate) fn endpoint(&self, id: EndpointId, credential: Option<Credential>) -> Endpoint {
        Endpoint {
            id,
            base_url: self.base_url.clone(),
            credential,
            allow_local: self.allow_local,
            dialect: self.dialect,
        }
    }
}

/// Where an endpoint's key is kept: `"keychain"`, `"file"`, or
/// `{ env = "NAME" }`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum KeySource {
    /// The OS keychain's entry for the endpoint.
    Keychain,
    /// The endpoint's private file beside the configuration.
    File,
    Env(String),
}

/// Why the configuration cannot be used. Every message names the file or the
/// variable, never a key.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ConfigError {
    #[error("reading {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("{} is larger than {MAX_BYTES} bytes", path.display())]
    TooLarge { path: PathBuf },
    #[error("{}, line {line}: {message}", path.display())]
    Parse {
        path: PathBuf,
        line: usize,
        message: String,
    },
    #[error("{}: {problem}", path.display())]
    Invalid { path: PathBuf, problem: Problem },
    #[error("OCLANK_MODEL: {0}")]
    ModelVariable(ModelRefError),
    #[error("OCLANK_MODEL is not text")]
    ModelVariableNotText,
    #[error("{}: setup cannot change it: {reason}", path.display())]
    Edit { path: PathBuf, reason: &'static str },
    #[error("writing {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
    #[error("writing {}: {source}; and what it held could not be put back: {restore}", path.display())]
    Unrestored {
        path: PathBuf,
        source: io::Error,
        restore: io::Error,
    },
    #[error("another oclank is changing the configuration ({} is held); try again when it is done", path.display())]
    Busy { path: PathBuf },
}

/// What is wrong with a configuration that parses.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Problem {
    #[error(
        "`{0}` is not an endpoint identifier: use lowercase letters, digits and hyphens, starting with a letter"
    )]
    EndpointId(String),
    #[error("`{BUILT_IN}` is built in and cannot be configured")]
    BuiltIn,
    #[error("`model`: {0}")]
    Model(ModelRefError),
    #[error("the model names endpoint `{0}`, which is not configured")]
    ModelEndpoint(String),
    #[error("a model entry names endpoint `{0}`, which is not configured")]
    EntryEndpoint(String),
    #[error("`{}` on `{}` has two model entries", .0.model.0, .0.endpoint.0)]
    DuplicateEntry(ModelRef),
    #[error(transparent)]
    Entry(CatalogError),
    #[error("endpoint `{0}` takes its key from an empty or malformed variable name")]
    KeyVariable(String),
}

/// Why `endpoint/model` text names no model.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ModelRefError {
    #[error("`{0}` is not `endpoint/model`")]
    Shape(String),
    #[error(
        "`{0}` is not an endpoint identifier: use lowercase letters, digits and hyphens, starting with a letter"
    )]
    EndpointId(String),
}

/// The file as it is spelled.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    model: Option<String>,
    #[serde(default)]
    endpoints: BTreeMap<String, EndpointConfig>,
    #[serde(default)]
    models: Vec<CatalogEntry>,
}

/// The lock file that serializes changes to the configuration and the keys
/// beside it.
const LOCK: &str = "config.lock";

/// Held while one process changes the configuration; dropping it lets the
/// next one in.
pub(crate) struct Lock {
    _file: File,
}

/// Takes the configuration's lock in `dir`, without waiting for it.
///
/// # Errors
///
/// Returns [`ConfigError::Busy`] when another process holds it, and
/// [`ConfigError::Write`] when the lock file cannot be made.
pub(crate) fn lock(dir: &Path) -> Result<Lock, ConfigError> {
    let path = dir.join(LOCK);
    let failed = |source| ConfigError::Write {
        path: path.clone(),
        source,
    };
    fs::create_dir_all(dir).map_err(failed)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(Lock { _file: file }),
        Err(TryLockError::WouldBlock) => Err(ConfigError::Busy { path }),
        Err(TryLockError::Error(error)) => Err(failed(error)),
    }
}

/// The model `OCLANK_MODEL` names, which overrides the configured one.
///
/// # Errors
///
/// Returns [`ConfigError::ModelVariableNotText`] when it is set to
/// something that is not text, rather than ignoring it, and
/// [`ConfigError::ModelVariable`] when it is not `endpoint/model`.
pub(crate) fn model_variable() -> Result<Option<ModelRef>, ConfigError> {
    match env::var("OCLANK_MODEL") {
        Ok(text) => parse_model_ref(&text)
            .map(Some)
            .map_err(ConfigError::ModelVariable),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(ConfigError::ModelVariableNotText),
    }
}

/// Reads the configuration in `dir`, with `chosen` in place of its model
/// when a flag or the variable chose one; `None` when there is no file yet.
///
/// # Errors
///
/// Returns [`ConfigError`] when the file cannot be read, is too large, does
/// not parse or is inconsistent, or when the model, chosen or configured,
/// is on an endpoint that is not configured.
pub(crate) fn load(dir: &Path, chosen: Option<ModelRef>) -> Result<Option<Config>, ConfigError> {
    let path = dir.join(FILE);
    let Some(text) = read(&path)? else {
        return Ok(None);
    };
    parse(&path, &text, chosen).map(Some)
}

/// The configuration `text`, the file at `path`, holds, with `chosen` in
/// place of its model.
fn parse(path: &Path, text: &str, chosen: Option<ModelRef>) -> Result<Config, ConfigError> {
    let raw: RawConfig = toml::from_str(text)
        .map_err(|error| parse_error(path, text, error.message(), error.span()))?;
    let invalid = |problem| ConfigError::Invalid {
        path: path.to_owned(),
        problem,
    };
    let mut config = check(raw).map_err(invalid)?;
    if chosen.is_some() {
        config.model = chosen;
    }
    if let Some(model) = &config.model
        && model.endpoint.0 != BUILT_IN
        && !config.endpoints.contains_key(&model.endpoint)
    {
        return Err(invalid(Problem::ModelEndpoint(model.endpoint.0.clone())));
    }
    Ok(config)
}

/// The file's text, or `None` when it does not exist.
fn read(path: &Path) -> Result<Option<String>, ConfigError> {
    let failed = |source| ConfigError::Read {
        path: path.to_owned(),
        source,
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error)),
    };
    let mut text = String::new();
    file.take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(failed)?;
    if !u64::try_from(text.len()).is_ok_and(|len| len <= MAX_BYTES) {
        return Err(ConfigError::TooLarge {
            path: path.to_owned(),
        });
    }
    Ok(Some(text))
}

/// The parse failure without the parser's quotation of the file, and with
/// its message screened, because a key pasted where a key source belongs
/// would otherwise be printed back.
fn parse_error(path: &Path, text: &str, message: &str, span: Option<Range<usize>>) -> ConfigError {
    let line = span.map_or(1, |span| {
        text.get(..span.start)
            .map_or(1, |before| before.matches('\n').count() + 1)
    });
    ConfigError::Parse {
        path: path.to_owned(),
        line,
        message: Redactor::new().redact(message).into_owned(),
    }
}

fn check(raw: RawConfig) -> Result<Config, Problem> {
    let mut endpoints = BTreeMap::new();
    for (name, endpoint) in raw.endpoints {
        if !is_endpoint_id(&name) {
            return Err(Problem::EndpointId(name));
        }
        if name == BUILT_IN {
            return Err(Problem::BuiltIn);
        }
        if let Some(KeySource::Env(variable)) = &endpoint.key
            && !is_variable_name(variable)
        {
            return Err(Problem::KeyVariable(name));
        }
        endpoints.insert(EndpointId(name), endpoint);
    }
    let mut seen = BTreeSet::new();
    for entry in &raw.models {
        if !endpoints.contains_key(&entry.model.endpoint) {
            return Err(Problem::EntryEndpoint(entry.model.endpoint.0.clone()));
        }
        if !seen.insert(&entry.model) {
            return Err(Problem::DuplicateEntry(entry.model.clone()));
        }
        entry.check().map_err(Problem::Entry)?;
    }
    let model = raw
        .model
        .as_deref()
        .map(parse_model_ref)
        .transpose()
        .map_err(Problem::Model)?;
    Ok(Config {
        model,
        endpoints,
        models: raw.models,
    })
}

/// Whether `name` can name an environment variable on every platform.
fn is_variable_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['=', '\0'])
}

/// The model `text` names as `endpoint/model`; the model part may itself
/// hold slashes, as gateway model names do.
pub(crate) fn parse_model_ref(text: &str) -> Result<ModelRef, ModelRefError> {
    let model: ModelRef = text
        .parse()
        .map_err(|NotModelRef(text)| ModelRefError::Shape(text))?;
    if !is_endpoint_id(&model.endpoint.0) {
        return Err(ModelRefError::EndpointId(model.endpoint.0));
    }
    Ok(model)
}

mod edit;

pub(crate) use edit::{Change, NewEntry, edited, write};

#[cfg(test)]
mod tests;
