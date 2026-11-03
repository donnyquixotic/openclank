//! The session's model made usable: its catalog entry, what it costs, and
//! its endpoint's adapter, holding the endpoint's key, which the redactor
//! the session records through holds too. The offline `echo/echo` is built
//! in and needs neither a configuration nor a key.

use std::sync::Arc;

use oclank_core::provider::{ModelRef, Prices, Protocol, Provider};
use oclank_core::record::{Binding, Money};
use oclank_core::redact::{RedactError, Redactor};
use oclank_providers::Echo;
use oclank_providers::catalog::{Catalog, CatalogEntry, CatalogError};
use oclank_providers::openai::{Endpoint, EndpointError, OpenAiCompatible};

use crate::config::{Config, EndpointConfig};
use crate::keys::{Key, KeyError, KeyStore};

/// The most output a request asks for, whatever more the model allows.
const MAX_OUTPUT_TOKENS: u32 = 16_384;

/// The output the built-in echo is asked for.
const ECHO_OUTPUT_TOKENS: u32 = 4096;

/// What a session needs to talk to its model.
pub(crate) struct Connection {
    pub(crate) binding: Binding,
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) prices: Prices,
    /// In tokens, per request.
    pub(crate) max_output: u32,
    /// Holds the endpoint's key; the session's writer must use this one.
    pub(crate) redactor: Arc<Redactor>,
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
    #[error("the built-in echo endpoint serves only `echo/echo`")]
    Echo,
    #[error(transparent)]
    Key(#[from] KeyError),
    #[error(transparent)]
    Endpoint(EndpointError),
    #[error("the key cannot be withheld: {0}")]
    Redact(#[from] RedactError),
}

/// Whether `model` is on the built-in echo endpoint.
pub(crate) fn is_echo(model: &ModelRef) -> bool {
    model.endpoint.0 == Echo::ENDPOINT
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
    let Config {
        endpoints, models, ..
    } = config;
    let endpoint = endpoints
        .get(&model.endpoint)
        .ok_or_else(|| ConnectError::NotConfigured(model.endpoint.0.clone()))?;
    let key = match key(endpoint) {
        Err(KeyError::Unusable {
            value: Some(value),
            endpoint,
            place,
            problem,
        }) => {
            value.withhold(redactor)?;
            return Err(ConnectError::Key(KeyError::Unusable {
                endpoint,
                place,
                problem,
                value: Some(value),
            }));
        }
        read => read?,
    };
    if let Some(key) = &key {
        key.register(redactor)?;
    }
    let screen = |text: &str| redactor.redact(text).into_owned();
    if endpoint.protocol == Protocol::AnthropicMessages {
        return Err(ConnectError::Protocol(screen(&model.endpoint.0)));
    }
    let catalog = Catalog::seed()?.with_entries(models);
    let entry = catalog
        .entry(model)
        .ok_or_else(|| ConnectError::NotInCatalog(screen(&name(model))))?;
    let prices = prices(entry).ok_or_else(|| ConnectError::Unpriced(screen(&name(model))))?;
    let described = Endpoint {
        id: model.endpoint.clone(),
        base_url: endpoint.base_url.clone(),
        credential: key.map(Key::into_credential),
        allow_local: endpoint.allow_local,
        dialect: endpoint.dialect,
    };
    let provider =
        OpenAiCompatible::new(described, entry.capabilities(), Arc::new(redactor.clone()))
            .map_err(|error| ConnectError::Endpoint(screened(error, redactor)))?;
    Ok(Connection {
        binding: binding(model),
        provider: Arc::new(provider),
        prices,
        max_output: entry.max_output.min(MAX_OUTPUT_TOKENS),
        redactor: Arc::new(redactor.clone()),
    })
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
    if model.model.0 != Echo::MODEL {
        return Err(ConnectError::Echo);
    }
    Ok(Connection {
        binding: binding(model),
        provider: Arc::new(Echo::new()),
        prices: Echo::prices(),
        max_output: ECHO_OUTPUT_TOKENS,
        redactor: Arc::new(Redactor::new()),
    })
}

fn binding(model: &ModelRef) -> Binding {
    Binding {
        endpoint: model.endpoint.0.clone(),
        model: model.model.0.clone(),
        effort: None,
    }
}

/// `model` as `endpoint/model`.
pub(crate) fn name(model: &ModelRef) -> String {
    format!("{}/{}", model.endpoint.0, model.model.0)
}

#[cfg(test)]
mod tests;
