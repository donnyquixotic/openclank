//! The session's model made usable: its catalog entry, what it costs, and
//! its endpoint's adapter, holding the endpoint's key, which the redactor
//! the session records through holds too; and the models the session can
//! switch to with what it read as it started. The offline `echo/echo` is
//! built in and needs neither a configuration nor a key.

use std::collections::BTreeMap;
use std::iter;
use std::sync::Arc;

use oclank_core::provider::{EndpointId, IdError, ModelRef, Prices, Protocol, Provider};
use oclank_core::record::{Binding, Money};
use oclank_core::redact::{RedactError, Redactor};
use oclank_core::session::{ModelUnavailable, Models, Opened};
use oclank_providers::Echo;
use oclank_providers::catalog::{Catalog, CatalogEntry, CatalogError};
use oclank_providers::http::EndpointError;
use oclank_providers::openai::OpenAiCompatible;

use crate::config::{Config, EndpointConfig};
use crate::keys::{Key, KeyError, KeyStore};

/// What a session needs to talk to its model.
pub(crate) struct Connection {
    pub(crate) binding: Binding,
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) prices: Prices,
    /// Holds the endpoint's key; the session's writer must use this one.
    pub(crate) redactor: Arc<Redactor>,
    pub(crate) models: Switchable,
    /// The variables commands are not given.
    pub(crate) excluded_variables: Vec<String>,
}

/// Why the model cannot be used. No message carries a key.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ConnectError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("`{0}` is not in the catalog: add a [[models]] entry for it")]
    NotInCatalog(String),
    #[error("`{0}` has no price: set `unmetered = true` on its entry to use it unmetered")]
    Unpriced(String),
    #[error("`{0}` is not configured")]
    NotConfigured(String),
    #[error("endpoint `{0}` speaks anthropic_messages, which is not in this build")]
    Protocol(String),
    #[error(
        "endpoint `{0}` takes a key, and a session reads keys only as it starts: start a new session on it"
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
    #[error("the key cannot be withheld: {0}")]
    Redact(#[from] RedactError),
}

/// Whether `model` is on the built-in echo endpoint.
pub(crate) fn is_echo(model: &ModelRef) -> bool {
    model.endpoint.as_str() == Echo::ENDPOINT
}

/// The connection to `model`, configured by `config` with keys from `keys`.
/// The key, or a value refused as one, joins `redactor` before anything
/// else can fail, and every later error is screened by it, so the caller
/// can screen what it shows of a failure with the same redactor.
///
/// # Errors
///
/// Returns [`ConnectError`] when the model is not in the catalog, is
/// unpriced and not unmetered, or its endpoint is not configured, speaks a
/// protocol this build lacks, has no usable key, or has an unusable URL.
pub(crate) fn connect(
    model: &ModelRef,
    config: Config,
    keys: &KeyStore<'_>,
    redactor: &mut Redactor,
) -> Result<Connection, ConnectError> {
    connect_with(
        model,
        config,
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

/// The connection to `model`, configured by `config`, with the key `key`
/// gives for its endpoint, asked before anything else can fail; otherwise
/// as [`connect`].
///
/// # Errors
///
/// As [`connect`], with `key`'s error for the key.
pub(crate) fn connect_with(
    model: &ModelRef,
    config: Config,
    key: impl FnOnce(&EndpointConfig) -> Result<Option<Key>, KeyError>,
    redactor: &mut Redactor,
) -> Result<Connection, ConnectError> {
    let endpoint = config
        .endpoints
        .get(&model.endpoint)
        .ok_or_else(|| ConnectError::NotConfigured(model.endpoint.to_string()))?;
    let key = register_key(key(endpoint), redactor)?;
    let redactor = Arc::new(redactor.clone());
    let excluded_variables = config.excluded_variables();
    let Config {
        endpoints, models, ..
    } = config;
    let models = Switchable {
        catalog: Some(Catalog::seed()?.with_entries(models)),
        endpoints,
        endpoint: model.endpoint.clone(),
        key,
        redactor,
        echo: echo_ref()?,
    };
    let opened = models.opened(model)?;
    Ok(Connection {
        binding: binding(model),
        provider: opened.provider,
        prices: opened.prices,
        redactor: Arc::clone(&models.redactor),
        models,
        excluded_variables,
    })
}

/// Registers a selected key or withholds its rejected value before returning the error.
///
/// # Errors
///
/// Returns the selected-key or redaction failure before provider admission.
pub(crate) fn register_key(
    key: Result<Option<Key>, KeyError>,
    redactor: &mut Redactor,
) -> Result<Option<Key>, ConnectError> {
    let key = match key {
        Ok(key) => key,
        Err(error) => {
            error.withhold_value(redactor)?;
            return Err(error.into());
        }
    };
    if let Some(key) = &key {
        key.register(redactor)?;
    }
    Ok(key)
}

/// The models a session can switch to: those the catalog has on the
/// session's endpoint, reached with the key the session started with; those
/// on a configured endpoint that takes no key; and the built-in echo. Keys
/// are read only as a session starts, so a model on another endpoint that
/// takes a key needs a new session.
pub(crate) struct Switchable {
    /// `None` for a session on the echo, which started without the
    /// configuration.
    catalog: Option<Catalog>,
    endpoints: BTreeMap<EndpointId, EndpointConfig>,
    endpoint: EndpointId,
    key: Option<Key>,
    /// The session's, holding its key.
    redactor: Arc<Redactor>,
    /// The built-in echo, which a switch can always name.
    echo: ModelRef,
}

impl Switchable {
    /// The adapter and prices for `model`.
    fn opened(&self, model: &ModelRef) -> Result<Opened, ConnectError> {
        if is_echo(model) {
            return echo_opened(model);
        }
        let screen = |text: &str| self.redactor.redact(text).into_owned();
        let not_configured = || ConnectError::NotConfigured(screen(model.endpoint.as_str()));
        let catalog = self.catalog.as_ref().ok_or_else(not_configured)?;
        let endpoint = self
            .endpoints
            .get(&model.endpoint)
            .ok_or_else(not_configured)?;
        let key = if model.endpoint == self.endpoint {
            self.key.clone()
        } else if endpoint.key.is_none() {
            None
        } else {
            return Err(ConnectError::KeyAtStart(screen(model.endpoint.as_str())));
        };
        if endpoint.protocol == Protocol::AnthropicMessages {
            return Err(ConnectError::Protocol(screen(model.endpoint.as_str())));
        }
        let entry = catalog
            .entry(model)
            .ok_or_else(|| ConnectError::NotInCatalog(screen(&model.to_string())))?;
        let prices =
            prices(entry).ok_or_else(|| ConnectError::Unpriced(screen(&model.to_string())))?;
        let described = endpoint.endpoint(model.endpoint.clone(), key.map(Key::into_credential));
        let provider =
            OpenAiCompatible::new(described, entry.capabilities(), Arc::clone(&self.redactor))
                .map_err(|error| ConnectError::Endpoint(screened(error, &self.redactor)))?;
        Ok(Opened {
            provider: Arc::new(provider),
            prices,
        })
    }

    /// The usable models a switch can name: the session's endpoint first,
    /// then the other endpoints that take no key and that this build speaks,
    /// then the built-in echo.
    pub(crate) fn names(&self) -> Vec<ModelRef> {
        let Some(catalog) = &self.catalog else {
            return Vec::new();
        };
        let others = self
            .endpoints
            .iter()
            .filter(|(id, endpoint)| {
                **id != self.endpoint
                    && endpoint.key.is_none()
                    && endpoint.protocol == Protocol::OpenAiCompatible
            })
            .map(|(id, _)| id);
        iter::once(&self.endpoint)
            .chain(others)
            .flat_map(|endpoint| catalog.shortlist(endpoint))
            .filter(|entry| prices(entry).is_some())
            .map(|entry| entry.model.clone())
            .chain(iter::once(self.echo.clone()))
            .collect()
    }
}

impl Models for Switchable {
    fn open(&self, model: &ModelRef) -> Result<Opened, ModelUnavailable> {
        self.opened(model)
            .map_err(|error| ModelUnavailable(error.to_string()))
    }
}

/// `error` with its text screened by `redactor`.
fn screened(error: EndpointError, redactor: &Redactor) -> EndpointError {
    match error {
        EndpointError::Url(text) => EndpointError::Url(redactor.redact(&text).into_owned()),
        EndpointError::Scheme(text) => EndpointError::Scheme(redactor.redact(&text).into_owned()),
    }
}

/// What `entry` charges: its prices, nothing when the user made it
/// unmetered, and `None` for an unpriced entry, which cannot be used.
pub(crate) fn prices(entry: &CatalogEntry) -> Option<Prices> {
    entry.prices.or_else(|| {
        entry.unmetered.then_some(Prices {
            input: Money::ZERO,
            output: Money::ZERO,
            cache_read: None,
            cache_write: None,
        })
    })
}

/// The connection to the built-in echo, which needs no configuration.
///
/// # Errors
///
/// Returns [`ConnectError::Echo`] for any model but `echo/echo`.
pub(crate) fn echo(model: &ModelRef) -> Result<Connection, ConnectError> {
    let opened = echo_opened(model)?;
    let redactor = Arc::new(Redactor::new());
    Ok(Connection {
        binding: binding(model),
        provider: opened.provider,
        prices: opened.prices,
        redactor: Arc::clone(&redactor),
        models: Switchable {
            catalog: None,
            endpoints: BTreeMap::new(),
            endpoint: model.endpoint.clone(),
            key: None,
            redactor,
            echo: echo_ref()?,
        },
        excluded_variables: Vec::new(),
    })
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
        prices: Echo::prices(),
    })
}

fn binding(model: &ModelRef) -> Binding {
    Binding {
        endpoint: model.endpoint.to_string(),
        model: model.model.to_string(),
        effort: None,
    }
}

#[cfg(test)]
mod tests;
