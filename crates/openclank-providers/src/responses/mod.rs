//! The `openai_responses` adapter: one Responses request per attempt, sent
//! to the configured base URL with its credential in the `Authorization`
//! header and nowhere else, its response decoded event by event into the
//! engine's stream events. Every request carries the whole conversation
//! and asks OpenAI to store nothing; reasoning items and each message's
//! phase go back exactly as they came. The adapter never retries: every
//! failure is reported as the variant that says what it proves.

mod decode;
mod request;

use std::sync::Arc;

use openclank_core::provider::{
    BoxStream, Capabilities, EndpointId, ModelId, ModelRequest, Protocol, Provider, ProviderError,
    StreamEvent,
};
use openclank_core::redact::Redactor;
use reqwest::RequestBuilder;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use tokio_util::sync::CancellationToken;

use crate::Proxy;
use crate::exchange::{self, Wire};
use crate::http::{Credential, EndpointError, Failed, Target};
use decode::Decoder;
use request::body;

/// An `openai_responses` endpoint, as setup describes it.
#[derive(Clone, Debug)]
pub struct Endpoint {
    /// The name bindings and records give it.
    pub id: EndpointId,
    /// Such as `https://api.openai.com/v1`; requests go to its `responses`.
    pub base_url: String,
    /// `None` for a gateway that needs no key.
    pub credential: Option<Credential>,
    /// Whether a model that reasons is asked for summaries of it, which an
    /// organization OpenAI hasn't verified may be refused.
    pub reasoning_summaries: bool,
}

impl Endpoint {
    /// Checks that the adapter can send to the endpoint, as
    /// [`OpenAiResponses::new`] does.
    ///
    /// # Errors
    ///
    /// As [`OpenAiResponses::new`].
    pub fn check(&self) -> Result<(), EndpointError> {
        self.target().map(drop)
    }

    fn target(&self) -> Result<Target, EndpointError> {
        Target::new(&self.base_url, "responses")
    }
}

/// The adapter for one endpoint.
pub struct OpenAiResponses {
    id: EndpointId,
    target: Target,
    credential: Option<Credential>,
    reasoning_summaries: bool,
    capabilities: Capabilities,
    redactor: Arc<Redactor>,
    proxy: Proxy,
}

impl OpenAiResponses {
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
            reasoning_summaries: endpoint.reasoning_summaries,
            capabilities,
            redactor,
            proxy,
        })
    }
}

impl Provider for OpenAiResponses {
    fn endpoint(&self) -> &EndpointId {
        &self.id
    }

    fn protocol(&self) -> Protocol {
        Protocol::OpenAiResponses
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

impl Wire for OpenAiResponses {
    type Decoder = Decoder;

    fn prepare(&self, request: &ModelRequest) -> Result<(RequestBuilder, Decoder), Failed> {
        let summaries = self.reasoning_summaries;
        let body = body(request, &self.capabilities, summaries, &self.redactor)
            .map_err(|error| Box::new(error.into()))?;
        let mut post = Target::client(request.limits.idle_timeout, &self.proxy)?
            .post(self.target.url.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "text/event-stream")
            .body(body);
        if let Some(credential) = &self.credential {
            post = post.bearer_auth(&credential.0);
        }
        Ok((post, Decoder::default()))
    }

    fn redactor(&self) -> &Redactor {
        &self.redactor
    }
}
