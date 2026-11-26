//! The user's configuration, `config.toml` in the configuration directory:
//! the session's model, the endpoints setup made, model entries that extend
//! the catalog, and the variables commands are not given. No key is ever in
//! it; an endpoint says where its key is kept. `OCLANK_MODEL` overrides the
//! model.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::num::NonZeroUsize;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oclank_core::frontend::View;
use oclank_core::provider::{
    Capabilities, EndpointId, IdError, ModelRef, ModelRefError, Protocol, Provider,
};
use oclank_core::record::{Effort, PermissionMode};
use oclank_core::redact::Redactor;
use oclank_core::session::Roles;
use oclank_core::session::{DEFAULT_MAX_AGENTS, MOST_AGENTS};
use oclank_providers::catalog::{CatalogEntry, CatalogError};
use oclank_providers::http::{Credential, EndpointError};
use oclank_providers::openai::{Dialect, OpenAiCompatible};
use oclank_providers::{Echo, Proxy, anthropic, openai};
use oclank_tui::settings::Screen;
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
    /// The mode a session starts in when `--mode` names none; `None` for
    /// ask.
    pub(crate) mode: Option<PermissionMode>,
    pub(crate) endpoints: BTreeMap<EndpointId, EndpointConfig>,
    /// Entries that replace or extend the catalog's.
    pub(crate) models: Vec<CatalogEntry>,
    /// Variables left out of every command's environment, besides the
    /// endpoints' key variables.
    pub(crate) env_exclude: Vec<String>,
    /// The models for planning and for agents beside the session's own.
    pub(crate) roles: Roles,
    /// How hard the session's model reasons, where it can be told; `None`
    /// for its own default.
    pub(crate) effort: Option<Effort>,
    /// How much the interface and `exec`'s text output show.
    pub(crate) view: View,
    /// Where the interface draws: `tui`.
    pub(crate) tui: Screen,
    /// Whether sandboxed commands get your network: `[sandbox] network`.
    pub(crate) network: bool,
    /// The most background agents that run at once: `max_agents`.
    pub(crate) max_agents: NonZeroUsize,
    /// The MCP servers a session starts, by name.
    pub(crate) mcp_servers: BTreeMap<String, McpServer>,
}

/// An MCP server as `[mcp_servers.<name>]` describes it: a program a
/// session starts and speaks to over its standard input and output. The
/// keys are Codex's for a stdio server.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct McpServer {
    pub(crate) command: String,
    #[serde(default)]
    pub(crate) args: Vec<String>,
    /// Set for the server, a `${VAR}` in a value read from your
    /// environment.
    #[serde(default)]
    pub(crate) env: BTreeMap<String, String>,
    /// Where it starts; the workspace when absent.
    pub(crate) cwd: Option<PathBuf>,
    /// The only tools offered, by the server's names; all when absent.
    pub(crate) enabled_tools: Option<Vec<String>>,
    /// The folders it starts in, each absolute or under `~/`; every
    /// session's when absent.
    pub(crate) folders: Option<Vec<String>>,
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
    pub(crate) dialect: Dialect,
}

impl EndpointConfig {
    /// The adapter for this endpoint, named `id`, sending `credential`
    /// through `proxy`, for models that can do what `capabilities` says.
    pub(crate) fn adapter(
        &self,
        id: EndpointId,
        credential: Option<Credential>,
        capabilities: Capabilities,
        redactor: Arc<Redactor>,
        proxy: Proxy,
    ) -> Result<Arc<dyn Provider>, EndpointError> {
        let base_url = self.base_url.clone();
        Ok(match self.protocol {
            Protocol::OpenAiCompatible => Arc::new(OpenAiCompatible::new(
                openai::Endpoint {
                    id,
                    base_url,
                    credential,
                    dialect: self.dialect,
                },
                capabilities,
                redactor,
                proxy,
            )?),
            Protocol::AnthropicMessages => Arc::new(anthropic::AnthropicMessages::new(
                anthropic::Endpoint {
                    id,
                    base_url,
                    credential,
                },
                capabilities,
                redactor,
                proxy,
            )?),
        })
    }
}

/// Checks that an endpoint named `id` speaking `protocol` at `base_url` can
/// be sent to.
pub(crate) fn check_endpoint(
    id: &EndpointId,
    protocol: Protocol,
    base_url: &str,
) -> Result<(), EndpointError> {
    let (id, base_url) = (id.clone(), base_url.to_owned());
    match protocol {
        Protocol::OpenAiCompatible => openai::Endpoint {
            id,
            base_url,
            credential: None,
            dialect: Dialect::default(),
        }
        .check(),
        Protocol::AnthropicMessages => anthropic::Endpoint {
            id,
            base_url,
            credential: None,
        }
        .check(),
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
    #[error(transparent)]
    EndpointId(IdError),
    #[error("`{BUILT_IN}` is built in and cannot be configured")]
    BuiltIn,
    #[error("`model`: {0}")]
    Model(ModelRefError),
    #[error("`roles.{0}`: {1}")]
    Role(&'static str, ModelRefError),
    #[error("the model names endpoint `{0}`, which is not configured")]
    ModelEndpoint(String),
    #[error("a model entry names endpoint `{0}`, which is not configured")]
    EntryEndpoint(String),
    #[error("`{}` on `{}` has two model entries", .0.model, .0.endpoint)]
    DuplicateEntry(ModelRef),
    #[error(transparent)]
    Entry(CatalogError),
    #[error("endpoint `{0}` takes its key from an empty or malformed variable name")]
    KeyVariable(String),
    #[error(
        "MCP server `{0}`: a name uses only letters, digits, `-` and `_`, has no `__` and doesn't end in `_`"
    )]
    McpName(String),
    #[error("MCP server `{0}`: `{1}` in `folders` is neither an absolute path nor under `~/`")]
    McpFolder(String, String),
    #[error("`max_agents` is {0}; it is from 1 to {MOST_AGENTS}")]
    MaxAgents(usize),
}

/// The file as it is spelled.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    model: Option<String>,
    mode: Option<PermissionMode>,
    effort: Option<Effort>,
    #[serde(default)]
    view: View,
    #[serde(default)]
    tui: Screen,
    max_agents: Option<usize>,
    #[serde(default)]
    endpoints: BTreeMap<String, EndpointConfig>,
    #[serde(default)]
    models: Vec<CatalogEntry>,
    #[serde(default)]
    env_exclude: Vec<String>,
    #[serde(default)]
    roles: RawRoles,
    #[serde(default)]
    sandbox: RawSandbox,
    #[serde(default)]
    mcp_servers: BTreeMap<String, McpServer>,
}

/// The `[sandbox]` table.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSandbox {
    #[serde(default)]
    network: bool,
}

/// The `[roles]` table as it is spelled: each a model as `/model` takes it.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRoles {
    planner: Option<String>,
    reviewer: Option<String>,
    agents: Option<String>,
}

impl RawRoles {
    fn check(self) -> Result<Roles, Problem> {
        let parse = |role: &'static str, text: Option<String>| {
            text.as_deref()
                .map(str::parse)
                .transpose()
                .map_err(|error| Problem::Role(role, error))
        };
        Ok(Roles {
            planner: parse("planner", self.planner)?,
            reviewer: parse("reviewer", self.reviewer)?,
            agents: parse("agents", self.agents)?,
        })
    }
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
    model_variable_with(env::var_os("OCLANK_MODEL"))
}

/// Parses an injected model variable with the startup selection semantics.
///
/// # Errors
///
/// As [`model_variable`].
pub(crate) fn model_variable_with(
    value: Option<OsString>,
) -> Result<Option<ModelRef>, ConfigError> {
    value
        .map(|value| {
            value
                .into_string()
                .map_err(|_| ConfigError::ModelVariableNotText)?
                .parse()
                .map_err(ConfigError::ModelVariable)
        })
        .transpose()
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
        && model.endpoint.as_str() != BUILT_IN
        && !config.endpoints.contains_key(&model.endpoint)
    {
        return Err(invalid(Problem::ModelEndpoint(model.endpoint.to_string())));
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

/// The parse failure with its line, without the parser's quotation of the
/// file.
fn parse_error(path: &Path, text: &str, message: &str, span: Option<Range<usize>>) -> ConfigError {
    let line = span.map_or(1, |span| {
        text.get(..span.start)
            .map_or(1, |before| before.matches('\n').count() + 1)
    });
    ConfigError::Parse {
        path: path.to_owned(),
        line,
        message: message.to_owned(),
    }
}

fn check(raw: RawConfig) -> Result<Config, Problem> {
    let mut endpoints = BTreeMap::new();
    for (name, endpoint) in raw.endpoints {
        let id = EndpointId::try_from(name).map_err(Problem::EndpointId)?;
        if id.as_str() == BUILT_IN {
            return Err(Problem::BuiltIn);
        }
        if let Some(KeySource::Env(variable)) = &endpoint.key
            && !is_variable_name(variable)
        {
            return Err(Problem::KeyVariable(id.to_string()));
        }
        endpoints.insert(id, endpoint);
    }
    let mut seen = BTreeSet::new();
    for entry in &raw.models {
        if !endpoints.contains_key(&entry.model.endpoint) {
            return Err(Problem::EntryEndpoint(entry.model.endpoint.to_string()));
        }
        if !seen.insert(&entry.model) {
            return Err(Problem::DuplicateEntry(entry.model.clone()));
        }
        entry.check().map_err(Problem::Entry)?;
    }
    let model = raw
        .model
        .as_deref()
        .map(str::parse)
        .transpose()
        .map_err(Problem::Model)?;
    Ok(Config {
        model,
        mode: raw.mode,
        endpoints,
        models: raw.models,
        env_exclude: raw.env_exclude,
        roles: raw.roles.check()?,
        effort: raw.effort,
        view: raw.view,
        tui: raw.tui,
        network: raw.sandbox.network,
        max_agents: max_agents(raw.max_agents)?,
        mcp_servers: check_servers(raw.mcp_servers)?,
    })
}

/// `servers`, once each one's name can't be read as part of another's
/// tool names, and each folder they list is absolute or under `~/`.
/// The `max_agents` the file sets, from 1 to [`MOST_AGENTS`], or six.
fn max_agents(set: Option<usize>) -> Result<NonZeroUsize, Problem> {
    match set {
        None => Ok(DEFAULT_MAX_AGENTS),
        Some(count) if count <= MOST_AGENTS => {
            NonZeroUsize::new(count).ok_or(Problem::MaxAgents(count))
        }
        Some(count) => Err(Problem::MaxAgents(count)),
    }
}

fn check_servers(
    servers: BTreeMap<String, McpServer>,
) -> Result<BTreeMap<String, McpServer>, Problem> {
    for (name, server) in &servers {
        let plain = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !plain || name.contains("__") || name.ends_with('_') {
            return Err(Problem::McpName(name.clone()));
        }
        for folder in server.folders.iter().flatten() {
            if !(Path::new(folder).is_absolute() || folder.starts_with("~/")) {
                return Err(Problem::McpFolder(name.clone(), folder.clone()));
            }
        }
    }
    Ok(servers)
}

impl Config {
    /// The variables commands are not given: each endpoint's key variable
    /// and the names `env_exclude` lists.
    pub(crate) fn excluded_variables(&self) -> Vec<String> {
        self.endpoints
            .values()
            .filter_map(|endpoint| match &endpoint.key {
                Some(KeySource::Env(name)) => Some(name.clone()),
                Some(KeySource::Keychain | KeySource::File) | None => None,
            })
            .chain(self.env_exclude.iter().cloned())
            .collect()
    }
}

/// Whether `name` can name an environment variable on every platform.
fn is_variable_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['=', '\0'])
}

mod edit;
pub(crate) mod panel;
pub(crate) mod shown;

pub(crate) use edit::{Change, NewEntry, edited, rewrite, write};

#[cfg(test)]
mod tests;
