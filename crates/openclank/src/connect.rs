//! The session's model made usable: its catalog entry, what it costs, and
//! its endpoint's adapter, holding the endpoint's key, which the redactor
//! the session records through holds too; and the models the session can
//! switch to with what it read as it started. The offline `echo/echo` is
//! built in and needs neither a configuration nor a key.

use std::borrow::Cow;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use openclank_core::session::DEFAULT_MAX_AGENTS;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::{env, iter};

use openclank_core::frontend::View;
use openclank_core::permissions::ModeChoice;
use openclank_core::provider::{EndpointId, IdError, ModelRef, Prices, Provider, Reasoning};
use openclank_core::record::Binding;
use openclank_core::redact::{RedactError, Redactor};
use openclank_core::session::{ModelUnavailable, Models, Opened, Roles};
use openclank_providers::catalog::{Catalog, CatalogEntry, CatalogError};
use openclank_providers::http::EndpointError;
use openclank_providers::{Echo, Proxy, ProxyError};
use openclank_tui::settings::{Screen, UsageShown};
use openclank_tui::theme::{Overrides, Theme};
use openclank_tui::{ModelDetails, Price};

use crate::config::{Config, EndpointConfig, McpServer};
use crate::keys::{Key, KeyError, KeyStore};
use openclank_core::hooks::Hooks;

/// What a session needs to talk to its model.
pub(crate) struct Connection {
    pub(crate) binding: Binding,
    pub(crate) provider: Arc<dyn Provider>,
    /// `None` for a model without a price.
    pub(crate) prices: Option<Prices>,
    /// Holds the endpoint's key; the session's writer must use this one.
    pub(crate) redactor: Arc<Redactor>,
    /// The mode the configuration starts sessions in, if it names one.
    pub(crate) mode: Option<ModeChoice>,
    pub(crate) models: Switchable,
    /// The variables commands are not given.
    pub(crate) excluded_variables: Vec<String>,
    /// What provider requests and `web_fetch` go through.
    pub(crate) proxy: Proxy,
    /// The models for planning and for agents beside the session's own.
    pub(crate) roles: Roles,
    /// How much the interface and `exec`'s text output show.
    pub(crate) view: View,
    /// Where the interface draws.
    pub(crate) tui: Screen,
    pub(crate) usage: UsageShown,
    pub(crate) theme: Theme,
    pub(crate) colors: Overrides,
    /// Whether sandboxed commands get your network.
    pub(crate) network: bool,
    /// The most background agents that run at once.
    pub(crate) max_agents: NonZeroUsize,
    /// The MCP servers a session starts, by name.
    pub(crate) mcp_servers: BTreeMap<String, McpServer>,
    pub(crate) hooks: Hooks,
    /// The catalog doesn't describe the session's model, so it runs on what
    /// [`CatalogEntry::assumed`] says.
    pub(crate) assumed: bool,
}

/// What follows a model's name when the catalog doesn't describe it: what
/// it runs with, and how to describe it.
pub(crate) fn assumed_limits() -> String {
    format!(
        "isn't in the catalog, so it runs with {} tokens of context and {} of output, no images or reasoning, and price unknown; a [[models]] entry in config.toml describes it",
        CatalogEntry::ASSUMED_CONTEXT,
        CatalogEntry::ASSUMED_MAX_OUTPUT
    )
}

/// Why the model cannot be used. No message carries a key.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ConnectError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("`{0}` is not configured")]
    NotConfigured(String),
    #[error(
        "endpoint `{0}` takes a key this session could not read as it started: fix it, then start a new session"
    )]
    KeyAtStart(String),
    #[error("the built-in echo endpoint serves only `echo/echo`")]
    Echo,
    #[error(transparent)]
    Id(#[from] IdError),
    #[error(transparent)]
    Key(#[from] KeyError),
    #[error(transparent)]
    Endpoint(EndpointError),
    #[error("the key cannot be redacted: {0}")]
    Redact(#[from] RedactError),
    #[error(transparent)]
    Proxy(#[from] ProxyError),
}

/// Whether `model` is on the built-in echo endpoint.
pub(crate) fn is_echo(model: &ModelRef) -> bool {
    model.endpoint.as_str() == Echo::ENDPOINT
}

/// The connection to `model`, configured by `config` and described by
/// `catalog`, with keys from `keys`.
/// Its key, and every other configured endpoint's key that can be read,
/// join `redactor` before anything else can fail, so the caller can redact
/// what it shows of a failure with the same redactor.
///
/// # Errors
///
/// Returns [`ConnectError`] when the model's endpoint is not configured, speaks a protocol this build lacks, has no
/// usable key, or has an unusable URL.
pub(crate) fn connect(
    model: &ModelRef,
    config: Config,
    catalog: Catalog,
    keys: &KeyStore<'_>,
    redactor: &mut Redactor,
) -> Result<Connection, ConnectError> {
    // Every configured key is replaced, not only the session's, and kept for
    // switching to its endpoint. One that cannot be read is in no use, so
    // there is nothing of it to replace.
    let mut others = BTreeMap::new();
    for (id, endpoint) in &config.endpoints {
        if *id != model.endpoint
            && let Some(Ok(key)) = endpoint.key.as_ref().map(|source| keys.read(id, source))
        {
            key.register(redactor)?;
            others.insert(id.clone(), key);
        }
    }
    connect_with(
        model,
        config,
        catalog,
        others,
        |endpoint| {
            endpoint
                .key
                .as_ref()
                .map(|source| keys.read(&model.endpoint, source))
                .transpose()
        },
        redactor,
    )
}

/// The connection to `model`, configured by `config` and described by
/// `catalog`, with the key `key` gives for its endpoint, asked before
/// anything else can fail, and the `others` keys read for the other
/// endpoints; otherwise as [`connect`].
///
/// # Errors
///
/// As [`connect`], with `key`'s error for the key.
pub(crate) fn connect_with(
    model: &ModelRef,
    config: Config,
    catalog: Catalog,
    mut others: BTreeMap<EndpointId, Key>,
    key: impl FnOnce(&EndpointConfig) -> Result<Option<Key>, KeyError>,
    redactor: &mut Redactor,
) -> Result<Connection, ConnectError> {
    let endpoint = config
        .endpoints
        .get(&model.endpoint)
        .ok_or_else(|| ConnectError::NotConfigured(model.endpoint.to_string()))?;
    let key = register_key(key(endpoint), redactor)?;
    crate::mcp::register_tokens(
        &config.mcp_servers,
        |variable| env::var(variable).ok(),
        redactor,
    );
    let proxy = proxy()?;
    let redactor = Arc::new(redactor.clone());
    let excluded_variables = config.excluded_variables();
    let Config {
        mode,
        endpoints,
        roles,
        effort,
        view,
        tui,
        usage,
        theme,
        colors,
        network,
        max_agents,
        mcp_servers,
        hooks,
        ..
    } = config;
    if let Some(key) = key {
        others.insert(model.endpoint.clone(), key);
    }
    let assumed = catalog.entry(model).is_none();
    let models = Switchable {
        catalog: Some(catalog),
        endpoints,
        endpoint: model.endpoint.clone(),
        keys: others,
        redactor,
        proxy: proxy.clone(),
        echo: echo_ref()?,
    };
    let opened = models.opened(model)?;
    Ok(Connection {
        binding: Binding {
            effort,
            ..binding(model)
        },
        provider: opened.provider,
        prices: opened.prices,
        redactor: Arc::clone(&models.redactor),
        models,
        mode,
        excluded_variables,
        proxy,
        roles,
        view,
        tui,
        usage,
        theme,
        colors,
        network,
        max_agents,
        mcp_servers,
        hooks,
        assumed,
    })
}

/// Registers the selected key, if any, with `redactor`.
///
/// # Errors
///
/// Returns the failure to read the key, or to register it.
pub(crate) fn register_key(
    key: Result<Option<Key>, KeyError>,
    redactor: &mut Redactor,
) -> Result<Option<Key>, ConnectError> {
    let key = key?;
    if let Some(key) = &key {
        key.register(redactor)?;
    }
    Ok(key)
}

/// The models a session can switch to: those the catalog has on a
/// configured endpoint that takes no key, or whose key the session read as
/// it started; and the built-in echo. Keys are read only as a session
/// starts, so an endpoint whose key could not be read then needs a new
/// session.
pub(crate) struct Switchable {
    /// `None` for a session on the echo, which started without the
    /// configuration.
    catalog: Option<Catalog>,
    endpoints: BTreeMap<EndpointId, EndpointConfig>,
    endpoint: EndpointId,
    /// The keys read as the session started, by endpoint.
    keys: BTreeMap<EndpointId, Key>,
    /// The session's, holding its key.
    redactor: Arc<Redactor>,
    proxy: Proxy,
    /// The built-in echo, which a switch can always name.
    echo: ModelRef,
}

impl Switchable {
    /// The adapter and prices for `model`.
    fn opened(&self, model: &ModelRef) -> Result<Opened, ConnectError> {
        if is_echo(model) {
            return echo_opened(model);
        }
        let not_configured = || ConnectError::NotConfigured(model.endpoint.to_string());
        let catalog = self.catalog.as_ref().ok_or_else(not_configured)?;
        let endpoint = self
            .endpoints
            .get(&model.endpoint)
            .ok_or_else(not_configured)?;
        let key = self.keys.get(&model.endpoint).cloned();
        if endpoint.key.is_some() && key.is_none() {
            return Err(ConnectError::KeyAtStart(model.endpoint.to_string()));
        }
        let entry = catalog.entry(model).map_or_else(
            || Cow::Owned(CatalogEntry::assumed(model.clone())),
            Cow::Borrowed,
        );
        let provider = endpoint
            .adapter(
                model.endpoint.clone(),
                key.map(Key::into_credential),
                entry.capabilities(),
                Arc::clone(&self.redactor),
                self.proxy.clone(),
            )
            .map_err(ConnectError::Endpoint)?;
        Ok(Opened {
            provider,
            prices: entry.prices.clone(),
        })
    }

    /// The usable models a switch can name: the session's endpoint first,
    /// then the other endpoints that take no key or whose key was read.
    pub(crate) fn names(&self) -> Vec<ModelRef> {
        self.usable().map_or_else(Vec::new, |entries| {
            entries.map(|entry| entry.model.clone()).collect()
        })
    }

    /// The endpoints the configuration in `dir` names, read when asked,
    /// that it didn't name as the session started: a session reads keys
    /// only as it starts, so it can't switch to them.
    pub(crate) fn added(&self, dir: Option<PathBuf>) -> impl Fn() -> Vec<EndpointId> + use<> {
        let known: Vec<EndpointId> = self.endpoints.keys().cloned().collect();
        move || {
            let config = dir
                .as_deref()
                .and_then(|dir| crate::config::load(dir, None).ok().flatten());
            config.map_or_else(Vec::new, |config| {
                config
                    .endpoints
                    .into_keys()
                    .filter(|id| !known.contains(id))
                    .collect()
            })
        }
    }

    /// Whether a model takes an effort level, as the catalog says.
    pub(crate) fn reasoning(&self) -> impl Fn(&ModelRef) -> bool + use<> {
        let catalog = self.catalog.clone();
        move |model| {
            catalog
                .as_ref()
                .and_then(|catalog| catalog.entry(model))
                .is_some_and(|entry| entry.reasoning != Reasoning::None)
        }
    }

    /// What a model's requests cost, as the status line says: nothing on
    /// an endpoint at this computer's loopback address, such as a local
    /// server's; known where the catalog prices the model, and for the
    /// echo; unknown otherwise.
    pub(crate) fn prices(&self) -> impl Fn(&ModelRef) -> Price + use<> {
        let catalog = self.catalog.clone();
        let echo = self.echo.clone();
        let local: Vec<EndpointId> = self
            .endpoints
            .iter()
            .filter(|(_, endpoint)| loopback(&endpoint.base_url))
            .map(|(id, _)| id.clone())
            .collect();
        move |model| {
            if local.contains(&model.endpoint) {
                Price::Local
            } else if *model == echo
                || catalog
                    .as_ref()
                    .and_then(|catalog| catalog.entry(model))
                    .is_some_and(|entry| entry.prices.is_some())
            {
                Price::Known
            } else {
                Price::Unknown
            }
        }
    }

    /// A model's short name, as the status line shows it: the catalog's
    /// name for it, as the catalog spells it, without a leading "Claude".
    pub(crate) fn short_names(&self) -> impl Fn(&ModelRef) -> Option<String> + use<> {
        let catalog = self.catalog.clone();
        move |model| {
            let name = &catalog.as_ref()?.entry(model)?.name;
            Some(name.strip_prefix("Claude ").unwrap_or(name).to_owned())
        }
    }

    /// What `/model`'s list shows beside a model, as the catalog says;
    /// `None` for one it doesn't describe.
    pub(crate) fn details(&self) -> impl Fn(&ModelRef) -> Option<ModelDetails> + use<> {
        let catalog = self.catalog.clone();
        move |model| {
            let entry = catalog.as_ref()?.entry(model)?;
            Some(ModelDetails {
                prices: entry
                    .prices
                    .as_ref()
                    .map(|prices| (prices.input, prices.output)),
                context: entry.context,
                recommended: entry.recommended,
            })
        }
    }

    /// The catalog's entries for the session's endpoint, then for the other
    /// endpoints that take no key or whose key was read; `None` for a
    /// session on the echo, which has no catalog.
    fn usable(&self) -> Option<impl Iterator<Item = &CatalogEntry>> {
        let catalog = self.catalog.as_ref()?;
        let others = self
            .endpoints
            .iter()
            .filter(|(id, endpoint)| {
                **id != self.endpoint && (endpoint.key.is_none() || self.keys.contains_key(*id))
            })
            .map(|(id, _)| id);
        Some(
            iter::once(&self.endpoint)
                .chain(others)
                .flat_map(|endpoint| catalog.shortlist(endpoint)),
        )
    }
}

impl Models for Switchable {
    fn open(&self, model: &ModelRef) -> Result<Opened, ModelUnavailable> {
        self.opened(model)
            .map_err(|error| ModelUnavailable(error.to_string()))
    }
}

impl Connection {
    /// The echo's connection with what your configuration sets beside the
    /// model: the mode, the view, the screen, the network and the MCP
    /// servers.
    pub(crate) fn configured(mut self, config: Config) -> Self {
        self.excluded_variables = config.excluded_variables();
        self.mode = config.mode;
        self.view = config.view;
        self.tui = config.tui;
        self.usage = config.usage;
        self.theme = config.theme;
        self.colors = config.colors;
        self.network = config.network;
        self.max_agents = config.max_agents;
        // The echo's redactor holds no endpoint's key, so it can take the
        // servers' tokens beside what it masked already.
        let mut redactor = Redactor::clone(&self.redactor);
        crate::mcp::register_tokens(
            &config.mcp_servers,
            |variable| env::var(variable).ok(),
            &mut redactor,
        );
        self.redactor = Arc::new(redactor);
        self.models.redactor = Arc::clone(&self.redactor);
        self.mcp_servers = config.mcp_servers;
        self.hooks = config.hooks;
        self.models.endpoints = config.endpoints;
        self
    }
}

/// The connection to the built-in echo, which needs no configuration,
/// masking what `redactor` holds.
///
/// # Errors
///
/// Returns [`ConnectError::Echo`] for any model but `echo/echo`.
pub(crate) fn echo(model: &ModelRef, redactor: &Redactor) -> Result<Connection, ConnectError> {
    let opened = echo_opened(model)?;
    let redactor = Arc::new(redactor.clone());
    Ok(Connection {
        binding: binding(model),
        provider: opened.provider,
        prices: opened.prices,
        redactor: Arc::clone(&redactor),
        models: Switchable {
            catalog: None,
            endpoints: BTreeMap::new(),
            endpoint: model.endpoint.clone(),
            keys: BTreeMap::new(),
            redactor,
            proxy: Proxy::default(),
            echo: echo_ref()?,
        },
        mode: None,
        excluded_variables: Vec::new(),
        proxy: proxy()?,
        roles: Roles::default(),
        view: View::default(),
        tui: Screen::default(),
        usage: UsageShown::default(),
        theme: Theme::default(),
        colors: Overrides::new(),
        network: false,
        max_agents: DEFAULT_MAX_AGENTS,
        mcp_servers: BTreeMap::new(),
        hooks: Hooks::default(),
        assumed: false,
    })
}

/// The proxy the environment names, if any.
pub(crate) fn proxy() -> Result<Proxy, ProxyError> {
    Proxy::from_variables(|name| env::var_os(name))
}

/// The built-in echo's model reference.
fn echo_ref() -> Result<ModelRef, IdError> {
    Ok(ModelRef {
        endpoint: Echo::ENDPOINT.parse()?,
        model: Echo::MODEL.parse()?,
    })
}

fn echo_opened(model: &ModelRef) -> Result<Opened, ConnectError> {
    if model.model.as_str() != Echo::MODEL {
        return Err(ConnectError::Echo);
    }
    Ok(Opened {
        provider: Arc::new(Echo::new()?),
        prices: Some(Echo::prices()),
    })
}

fn binding(model: &ModelRef) -> Binding {
    Binding {
        endpoint: model.endpoint.to_string(),
        model: model.model.to_string(),
        effort: None,
    }
}

/// Whether `base_url` names this computer: `localhost` or a loopback
/// address.
fn loopback(base_url: &str) -> bool {
    url::Url::parse(base_url).is_ok_and(|url| match url.host() {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    })
}

#[cfg(test)]
mod tests;
