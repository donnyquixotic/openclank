//! The `openai_compatible` adapter: one chat-completions request per
//! attempt, sent to the configured base URL, its credential in the
//! `Authorization` header and nowhere else. The adapter never retries:
//! every failure is reported as the variant that says what it proves.

use std::sync::Arc;

use openclank_core::provider::{
    BoxStream, Capabilities, EndpointId, ModelId, ModelRequest, Protocol, Provider, ProviderError,
    StreamEvent,
};
use openclank_core::redact::Redactor;
use reqwest::RequestBuilder;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use tokio_util::sync::CancellationToken;

use super::{Decoder, Dialect, body};
use crate::Proxy;
use crate::exchange::{self, Wire};
use crate::http::{Credential, EndpointError, Failed, Target};

/// An `openai_compatible` endpoint, as setup describes it.
#[derive(Clone, Debug)]
pub struct Endpoint {
    /// The name bindings and records give it.
    pub id: EndpointId,
    /// Such as `https://openrouter.ai/api/v1`; requests go to its
    /// `chat/completions`.
    pub base_url: String,
    /// `None` for a local server that needs no key.
    pub credential: Option<Credential>,
    /// How its chat completions differ from the reference.
    pub dialect: Dialect,
}

impl Endpoint {
    /// Checks that the adapter can send to the endpoint, as
    /// [`OpenAiCompatible::new`] does.
    ///
    /// # Errors
    ///
    /// As [`OpenAiCompatible::new`].
    pub fn check(&self) -> Result<(), EndpointError> {
        self.target().map(drop)
    }

    fn target(&self) -> Result<Target, EndpointError> {
        Target::new(&self.base_url, "chat/completions")
    }
}

/// The adapter for one endpoint.
pub struct OpenAiCompatible {
    id: EndpointId,
    target: Target,
    credential: Option<Credential>,
    dialect: Dialect,
    capabilities: Capabilities,
    redactor: Arc<Redactor>,
    proxy: Proxy,
}

impl OpenAiCompatible {
    /// The adapter for `endpoint`, whose models can do what `capabilities`
    /// says, sending through `proxy` and replacing the keys `redactor` holds
    /// in its requests and error excerpts.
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
        Ok(Self {
            target: endpoint.target()?,
            id: endpoint.id,
            credential: endpoint.credential,
            dialect: endpoint.dialect,
            capabilities,
            redactor,
            proxy,
        })
    }
}

impl Provider for OpenAiCompatible {
    fn endpoint(&self) -> &EndpointId {
        &self.id
    }

    fn protocol(&self) -> Protocol {
        Protocol::OpenAiCompatible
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

impl Wire for OpenAiCompatible {
    type Decoder = Decoder;

    fn prepare(&self, request: &ModelRequest) -> Result<(RequestBuilder, Decoder), Failed> {
        let body = body(
            request,
            self.dialect,
            self.capabilities.cache,
            &self.redactor,
        )
        .map_err(|error| Box::new(error.into()))?;
        let mut post = Target::client(request.limits.idle_timeout, &self.proxy)?
            .post(self.target.url.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "text/event-stream")
            .body(body);
        if let Some(credential) = &self.credential {
            post = post.bearer_auth(&credential.0);
        }
        Ok((post, Decoder::new(self.dialect.reasoning_delta_field)))
    }

    fn redactor(&self) -> &Redactor {
        &self.redactor
    }
}
