//! The user's configuration, `config.toml` in the configuration directory:
//! the session's model, the endpoints setup made, model entries that extend
//! the catalog, and the variables commands are not given. No endpoint's key
//! is in it; an endpoint says where its key is kept. An MCP server's
//! variables and headers may hold secrets, so a change keeps the file's
//! permissions. `OPENCLANK_MODEL` overrides the model.

use crate::remote;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read};
use std::num::NonZeroUsize;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use openclank_core::frontend::View;
use openclank_core::hooks::{self, Hook, Hooks};
use openclank_core::permissions::ModeChoice;
use openclank_core::provider::{
    Capabilities, EndpointId, IdError, ModelRef, ModelRefError, Protocol, Provider,
};
use openclank_core::record::{Effort, PermissionMode};
use openclank_core::redact::Redactor;
use openclank_core::session::Roles;
use openclank_core::session::{DEFAULT_MAX_AGENTS, MOST_AGENTS};
use openclank_providers::catalog::{CatalogEntry, CatalogError};
use openclank_providers::http::{Credential, EndpointError};
use openclank_providers::openai::{Dialect, OpenAiCompatible};
use openclank_providers::{Echo, Proxy, anthropic, openai, responses};
use openclank_tui::settings::{Screen, UsageShown};
use openclank_tui::theme::{Overrides, Rgb, Role, Theme};
use regex::Regex;
use serde::Deserialize;
use url::{Host, Url};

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
    pub(crate) mode: Option<ModeChoice>,
    pub(crate) endpoints: BTreeMap<EndpointId, EndpointConfig>,
    /// Entries that replace or extend the catalog's.
    pub(crate) models: Vec<CatalogEntry>,
    /// Variables left out of every command's environment, besides the
    /// endpoints' key variables.
    pub(crate) env_exclude: Vec<String>,
    /// The models for planning and for agents beside the session's own,
    /// and the top-level `fallback_model`.
    pub(crate) roles: Roles,
    /// How hard the session's model reasons, where it can be told; `None`
    /// for its own default.
    pub(crate) effort: Option<Effort>,
    /// How much the interface and `exec`'s text output show.
    pub(crate) view: View,
    /// Where the interface draws: `tui`.
    pub(crate) tui: Screen,
    /// What the status line shows of the session's use.
    pub(crate) usage: UsageShown,
    pub(crate) theme: Theme,
    /// The roles `[colors]` recolours.
    pub(crate) colors: Overrides,
    /// Whether sandboxed commands get your network: `[sandbox] network`.
    pub(crate) network: bool,
    /// The most background agents that run at once: `max_agents`.
    pub(crate) max_agents: NonZeroUsize,
    /// The MCP servers a session starts, by name.
    pub(crate) mcp_servers: BTreeMap<String, McpServer>,
    /// Your hooks, from this file alone.
    pub(crate) hooks: Hooks,
    /// The hooks this build doesn't run, as `Event` or `Event: type`, which
    /// `doctor` names.
    pub(crate) hooks_unsupported: Vec<String>,
    /// Your phone remote's settings: `[remote]`, from this file alone.
    pub(crate) remote: Option<remote::Settings>,
}

/// An MCP server as `[mcp_servers.<name>]` describes it, with Codex's
/// keys: a program a session starts, or a server at an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct McpServer {
    pub(crate) transport: Transport,
    /// The only tools offered, by the server's names; all when absent.
    pub(crate) enabled_tools: Option<Vec<String>>,
    /// The folders it starts in, each absolute or under `~/`; every
    /// session's when absent.
    pub(crate) folders: Option<Vec<String>>,
}

/// How a session reaches an MCP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Transport {
    /// A program spoken to over its standard input and output.
    Stdio {
        command: String,
        args: Vec<String>,
        /// Set for the server, a `${VAR}` in a value read from your
        /// environment.
        env: BTreeMap<String, String>,
        /// Where it starts; the workspace when absent.
        cwd: Option<PathBuf>,
    },
    /// A streamable-HTTP server.
    Http(HttpServer),
}

/// A streamable-HTTP server and the headers every request to it carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HttpServer {
    /// Over `https`, or `http` to this machine.
    pub(crate) url: Url,
    /// The variable holding the token sent as `Authorization: Bearer`.
    pub(crate) bearer_token_env_var: Option<String>,
    pub(crate) http_headers: BTreeMap<String, String>,
    /// Each header's value, read from the variable named.
    pub(crate) env_http_headers: BTreeMap<String, String>,
}

impl HttpServer {
    /// The variables whose values the server's requests carry.
    pub(crate) fn variables(&self) -> impl Iterator<Item = &str> {
        self.bearer_token_env_var
            .iter()
            .chain(self.env_http_headers.values())
            .map(String::as_str)
    }
}

/// `[mcp_servers.<name>]` as written, before [`check_servers`] reads it as
/// one transport or the other.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMcpServer {
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: Option<PathBuf>,
    url: Option<String>,
    bearer_token_env_var: Option<String>,
    #[serde(default)]
    http_headers: BTreeMap<String, String>,
    #[serde(default)]
    env_http_headers: BTreeMap<String, String>,
    enabled_tools: Option<Vec<String>>,
    folders: Option<Vec<String>>,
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
    /// Whether `openai_responses` asks a model that reasons for summaries
    /// of it; written by hand, for an organization OpenAI hasn't verified.
    #[serde(default = "asks_summaries")]
    pub(crate) reasoning_summaries: bool,
}

/// Summaries are asked for unless the endpoint says otherwise.
const fn asks_summaries() -> bool {
    true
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
            Protocol::OpenAiResponses => Arc::new(responses::OpenAiResponses::new(
                responses::Endpoint {
                    id,
                    base_url,
                    credential,
                    reasoning_summaries: self.reasoning_summaries,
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
        Protocol::OpenAiResponses => responses::Endpoint {
            id,
            base_url,
            credential: None,
            reasoning_summaries: true,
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
    #[error("OPENCLANK_MODEL: {0}")]
    ModelVariable(ModelRefError),
    #[error("OPENCLANK_MODEL is not text")]
    ModelVariableNotText,
    #[error("{}: can't be changed: {reason}", path.display())]
    Edit { path: PathBuf, reason: &'static str },
    #[error("writing {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
    #[error("writing {}: {source}; and what it held could not be put back: {restore}", path.display())]
    Unrestored {
        path: PathBuf,
        source: io::Error,
        restore: io::Error,
    },
    #[error("another OpenClank process is changing the configuration ({} is held); try again when it is done", path.display())]
    Busy { path: PathBuf },
}

/// What is wrong with a configuration that parses.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Problem {
    #[error("`[remote]`: {0}")]
    Remote(#[from] remote::SettingsError),
    #[error(transparent)]
    EndpointId(IdError),
    #[error("`{BUILT_IN}` is built in and cannot be configured")]
    BuiltIn,
    #[error("`model`: {0}")]
    Model(ModelRefError),
    #[error("`roles.{0}`: {1}")]
    Role(&'static str, ModelRefError),
    #[error("`fallback_model`: {0}")]
    Fallback(ModelRefError),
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
    #[error(
        "MCP server `{0}`: give either `command`, with `args`, `env` and `cwd`, or `url`, with its headers"
    )]
    McpTransport(String),
    #[error("MCP server `{0}`: `url` must use https, or http to this machine: {1}")]
    McpUrl(String, McpUrlError),
    #[error("hook matcher `{0}` isn't a regular expression: {1}")]
    HookMatcher(String, String),
    #[error("`[colors]`: `{0}` isn't a colour written as #rrggbb")]
    Color(String),
}

/// Why an MCP server's `url` isn't one its messages may be sent to.
#[derive(Debug, thiserror::Error)]
pub(crate) enum McpUrlError {
    #[error(transparent)]
    Parse(#[from] url::ParseError),
    #[error("it has no host")]
    NoHost,
    #[error("`{scheme}` to {host}")]
    Scheme { scheme: String, host: String },
}

/// The file as it is spelled.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    model: Option<String>,
    fallback_model: Option<String>,
    mode: Option<RawMode>,
    effort: Option<Effort>,
    output: Option<View>,
    /// The older name of `output`, still read.
    view: Option<View>,
    #[serde(default)]
    tui: Screen,
    #[serde(default)]
    usage: UsageShown,
    max_agents: Option<usize>,
    #[serde(default)]
    theme: Theme,
    #[serde(default)]
    colors: BTreeMap<Role, String>,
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
    mcp_servers: BTreeMap<String, RawMcpServer>,
    #[serde(default)]
    hooks: BTreeMap<String, Vec<RawHookGroup>>,
    #[serde(default)]
    remote: remote::RawRemote,
}

/// `mode`: the four modes, and auto without the sandbox, which `--mode`
/// has no name for.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum RawMode {
    Read,
    Ask,
    Allow,
    Auto,
    AutoNoSandbox,
}

impl From<RawMode> for ModeChoice {
    fn from(mode: RawMode) -> Self {
        match mode {
            RawMode::Read => PermissionMode::Read.into(),
            RawMode::Ask => PermissionMode::Ask.into(),
            RawMode::Allow => PermissionMode::Allow.into(),
            RawMode::Auto => PermissionMode::Auto.into(),
            RawMode::AutoNoSandbox => Self::AutoWithoutSandbox,
        }
    }
}

/// `[[hooks.<Event>]]`: the tools it matches, and its commands.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHookGroup {
    matcher: Option<String>,
    #[serde(default)]
    hooks: Vec<RawHook>,
}

/// `[[hooks.<Event>.hooks]]`. Other fields are left alone, so a hook of a
/// type this build doesn't run is listed and skipped.
#[derive(Deserialize)]
struct RawHook {
    #[serde(rename = "type")]
    kind: String,
    command: Option<String>,
    /// In seconds.
    timeout: Option<u64>,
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
    judge: Option<String>,
}

impl RawRoles {
    /// The roles, with the top-level `fallback_model` as `fallback`.
    fn check(self, fallback: Option<&str>) -> Result<Roles, Problem> {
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
            judge: parse("judge", self.judge)?,
            fallback: fallback
                .map(str::parse)
                .transpose()
                .map_err(Problem::Fallback)?,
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

/// The model `OPENCLANK_MODEL` names, which overrides the configured one.
///
/// # Errors
///
/// Returns [`ConfigError::ModelVariableNotText`] when it is set to
/// something that is not text, rather than ignoring it, and
/// [`ConfigError::ModelVariable`] when it is not `endpoint/model`.
pub(crate) fn model_variable() -> Result<Option<ModelRef>, ConfigError> {
    model_variable_with(env::var_os("OPENCLANK_MODEL"))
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
        mode: raw.mode.map(ModeChoice::from),
        endpoints,
        models: raw.models,
        env_exclude: raw.env_exclude,
        roles: raw.roles.check(raw.fallback_model.as_deref())?,
        effort: raw.effort,
        view: raw.output.or(raw.view).unwrap_or_default(),
        tui: raw.tui,
        usage: raw.usage,
        theme: raw.theme,
        colors: raw
            .colors
            .into_iter()
            .map(|(role, value)| {
                Rgb::parse(&value)
                    .map(|rgb| (role, rgb))
                    .ok_or(Problem::Color(value))
            })
            .collect::<Result<_, _>>()?,
        network: raw.sandbox.network,
        max_agents: max_agents(raw.max_agents)?,
        mcp_servers: check_servers(raw.mcp_servers)?,
        hooks: read_hooks(&raw.hooks)?,
        hooks_unsupported: unsupported_hooks(&raw.hooks),
        remote: raw.remote.settings()?,
    })
}

/// The hooks of the three events this build runs, as `raw` lists them,
/// each `command` hook with its matcher read as a regular expression.
fn read_hooks(raw: &BTreeMap<String, Vec<RawHookGroup>>) -> Result<Hooks, Problem> {
    let mut hooks = Hooks {
        powershell: cfg!(windows),
        ..Hooks::default()
    };
    for (event, groups) in raw {
        let list = match event.as_str() {
            "PreToolUse" => &mut hooks.pre_tool_use,
            "PostToolUse" => &mut hooks.post_tool_use,
            "Stop" => &mut hooks.stop,
            _ => continue,
        };
        for group in groups {
            let matcher = group
                .matcher
                .as_deref()
                .filter(|_| event != "Stop")
                .map(|matcher| {
                    Regex::new(matcher).map_err(|error| {
                        Problem::HookMatcher(matcher.to_owned(), error.to_string())
                    })
                })
                .transpose()?;
            for hook in &group.hooks {
                let (Some(command), "command") = (&hook.command, hook.kind.as_str()) else {
                    continue;
                };
                list.push(Hook {
                    matcher: matcher.clone(),
                    command: command.clone(),
                    timeout: hook
                        .timeout
                        .map_or(hooks::DEFAULT_TIMEOUT, Duration::from_secs),
                });
            }
        }
    }
    Ok(hooks)
}

/// The events and hook types in `raw` this build doesn't run.
fn unsupported_hooks(raw: &BTreeMap<String, Vec<RawHookGroup>>) -> Vec<String> {
    raw.iter()
        .flat_map(|(event, groups)| {
            let supported = matches!(event.as_str(), "PreToolUse" | "PostToolUse" | "Stop");
            let whole = (!supported).then(|| event.clone());
            let kinds = groups
                .iter()
                .flat_map(|group| &group.hooks)
                .filter(move |hook| supported && hook.kind != "command")
                .map(move |hook| format!("{event}: {}", hook.kind));
            whole.into_iter().chain(kinds)
        })
        .collect()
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

/// tool names, each is a program or an address but not both, and each
/// folder they list is absolute or under `~/`.
fn check_servers(
    servers: BTreeMap<String, RawMcpServer>,
) -> Result<BTreeMap<String, McpServer>, Problem> {
    servers
        .into_iter()
        .map(|(name, raw)| {
            let plain = name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if !plain || name.contains("__") || name.ends_with('_') {
                return Err(Problem::McpName(name));
            }
            if let Some(folder) = raw
                .folders
                .iter()
                .flatten()
                .find(|folder| !(Path::new(folder).is_absolute() || folder.starts_with("~/")))
            {
                return Err(Problem::McpFolder(name, folder.clone()));
            }
            let server = raw.check(&name)?;
            Ok((name, server))
        })
        .collect()
}

impl RawMcpServer {
    /// The program `command` names, or the server at `url`, with the rest
    /// of the keys for that one; a key of the other is a problem.
    fn check(self, name: &str) -> Result<McpServer, Problem> {
        let Self {
            command,
            args,
            env,
            cwd,
            url,
            bearer_token_env_var,
            http_headers,
            env_http_headers,
            enabled_tools,
            folders,
        } = self;
        let stdio_keys = !args.is_empty() || !env.is_empty() || cwd.is_some();
        let http_keys = bearer_token_env_var.is_some()
            || !http_headers.is_empty()
            || !env_http_headers.is_empty();
        let transport = match (command, url) {
            (Some(command), None) if !http_keys => Transport::Stdio {
                command,
                args,
                env,
                cwd,
            },
            (None, Some(url)) if !stdio_keys => Transport::Http(HttpServer {
                url: http_url(&url).map_err(|error| Problem::McpUrl(name.to_owned(), error))?,
                bearer_token_env_var,
                http_headers,
                env_http_headers,
            }),
            _ => return Err(Problem::McpTransport(name.to_owned())),
        };
        Ok(McpServer {
            transport,
            enabled_tools,
            folders,
        })
    }
}

/// `url` parsed, when it uses `https`, or `http` to a loopback address,
/// where nothing it carries leaves the machine.
fn http_url(url: &str) -> Result<Url, McpUrlError> {
    let parsed = Url::parse(url)?;
    let loopback = match parsed.host() {
        Some(Host::Domain(domain)) => domain == "localhost",
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => return Err(McpUrlError::NoHost),
    };
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" if loopback => Ok(parsed),
        scheme => Err(McpUrlError::Scheme {
            scheme: scheme.to_owned(),
            host: parsed.host_str().unwrap_or_default().to_owned(),
        }),
    }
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

pub(crate) mod edit;
pub(crate) mod panel;
pub(crate) mod shown;

pub(crate) use edit::{Change, NewEntry, edited, rewrite, rewritten, write};

#[cfg(test)]
mod tests;
