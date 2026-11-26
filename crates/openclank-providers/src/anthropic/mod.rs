//! The `anthropic_messages` adapter: one Messages request per attempt, sent
//! to the configured base URL with its credential in the `x-api-key` header
//! and nowhere else, its response decoded event by event into the engine's
//! stream events. Thinking blocks go back exactly as they came, and where
//! the model caches, the request marks where its cache ends. The adapter
//! never retries: every failure is reported as the variant that says what
//! it proves.

mod decode;
mod request;

use std::sync::Arc;

use openclank_core::provider::{
    BoxStream, Cache, Capabilities, EndpointId, ModelId, ModelRequest, Protocol, Provider,
    ProviderError, StreamEvent,
};
use openclank_core::redact::Redactor;
use reqwest::RequestBuilder;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use tokio_util::sync::CancellationToken;

use crate::Proxy;
use crate::exchange::{self, Wire};
use crate::http::{Credential, EndpointError, Failed, Target};
use decode::Decoder;
use request::{BLOCK_BINDING_BETA, body};

/// The API version every request names.
const API_VERSION: &str = "2026-10-21";

/// An `anthropic_messages` endpoint, as setup describes it.
#[derive(Clone, Debug)]
pub struct Endpoint {
    /// The name bindings and records give it.
    pub id: EndpointId,
    /// Such as `https://api.anthropic.com`; requests go to its
    /// `v1/messages`.
    pub base_url: String,
    /// `None` for a gateway that needs no key.
    pub credential: Option<Credential>,
}

impl Endpoint {
    /// Checks that the adapter can send to the endpoint, as
    /// [`AnthropicMessages::new`] does.
    ///
    /// # Errors
    ///
    /// As [`AnthropicMessages::new`].
    pub fn check(&self) -> Result<(), EndpointError> {
        self.target().map(drop)
    }

    fn target(&self) -> Result<Target, EndpointError> {
        Target::new(&self.base_url, "v1/messages")
    }
}

/// The adapter for one endpoint.
pub struct AnthropicMessages {
    id: EndpointId,
    target: Target,
    credential: Option<Credential>,
    capabilities: Capabilities,
    redactor: Arc<Redactor>,
    proxy: Proxy,
}

impl AnthropicMessages {
    /// The adapter for `endpoint`, whose models can do what `capabilities`
    /// says, sending through `proxy` and replacing the keys `redactor` holds
    /// in its requests and error excerpts. A model the catalog says caches
    /// is cached at the breakpoints each request marks.
    ///
    /// # Errors
    ///
    /// Returns [`EndpointError`] for a base URL that does not parse or has
    /// no host, and for a scheme other than `https` or `http`.
    pub fn new(
        endpoint: Endpoint,
        capabilities: Capabilities,
        redactor: Arc<Redactor>,
        proxy: Proxy,
    ) -> Result<Self, EndpointError> {
        let cache = match capabilities.cache {
            Cache::None => Cache::None,
            Cache::Automatic | Cache::Breakpoints | Cache::Requested => Cache::Breakpoints,
        };
        Ok(Self {
            target: endpoint.target()?,
            id: endpoint.id,
            credential: endpoint.credential,
            capabilities: Capabilities {
                cache,
                ..capabilities
            },
            redactor,
            proxy,
        })
    }
}

impl Provider for AnthropicMessages {
    fn endpoint(&self) -> &EndpointId {
        &self.id
    }

    fn protocol(&self) -> Protocol {
        Protocol::AnthropicMessages
    }

    fn capabilities(&self, _: &ModelId) -> Capabilities {
        self.capabilities
    }

    fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'_, Result<StreamEvent, ProviderError>> {
        exchange::stream(self, request, cancel)
    }
}

impl Wire for AnthropicMessages {
    type Decoder = Decoder;

    fn prepare(&self, request: &ModelRequest) -> Result<(RequestBuilder, Decoder), Failed> {
        let body = body(request, &self.capabilities, &self.redactor)
            .map_err(|error| Box::new(error.into()))?;
        let mut post = Target::client(request.limits.idle_timeout, &self.proxy)?
            .post(self.target.url.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "text/event-stream")
            .header("anthropic-version", API_VERSION)
            .header("anthropic-beta", BLOCK_BINDING_BETA)
            .body(body);
        if let Some(credential) = &self.credential {
            post = post.header("x-api-key", &credential.0);
        }
        Ok((post, Decoder::default()))
    }

    fn redactor(&self) -> &Redactor {
        &self.redactor
    }
}
