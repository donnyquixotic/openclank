//! The `openai_compatible` adapter: one chat-completions request per
//! attempt, sent to an admitted, pinned destination over TLS unless the
//! endpoint allows a local plaintext service, its credential in the
//! `Authorization` header and nowhere else, and its response read in bounded
//! chunks through the framer and the decoder. The adapter never retries:
//! every failure is reported as the variant that says what it proves.

use std::collections::VecDeque;
use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::{Arc, Once};
use std::task::Poll;
use std::time::Duration;

use oclank_core::provider::{
    BoxStream, Capabilities, ContentBlock, EndpointId, InvalidReason, ModelId, ModelRequest,
    Protocol, Provider, ProviderError, RefusedReason, StreamEvent, TokenEstimate, UsageSeen,
    presentation_withheld,
};
use oclank_core::redact::{Redactor, WITHHELD};
use reqwest::header::{ACCEPT, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Client, Response, Url};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use super::{Decoder, Dialect, body};
use crate::destination::{self, Destination, Refusal};
use crate::sse::{Framer, MAX_CHUNK_BYTES};

/// The most of an error response's body kept as its excerpt, in bytes.
const MAX_EXCERPT_BYTES: usize = 4 * 1024;

/// The most of an error response's body read to check it whole before an
/// excerpt is cut from it: room for the longest known value with every
/// character spelled as a six-byte JSON escape, and to spare.
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

/// The excerpt of an error body that was not read to its end.
const NOT_READ_WHOLE: &str = "[excerpt withheld: the body was not read whole]";

/// Text bytes a token stands for in the estimate, as a ratio of 2.5, with a
/// 20 percent margin on top: twelve tokens per twenty-five bytes.
const TOKENS_PER_25_BYTES: u64 = 12;

/// What an image adds to the estimate.
const TOKENS_PER_IMAGE: u64 = 1600;

/// A key for one endpoint, never shown.
#[derive(Clone)]
pub struct Credential(String);

impl Credential {
    /// The key `value`, which the caller has also registered with the
    /// redactor.
    #[must_use]
    pub const fn new(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credential([withheld])")
    }
}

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
    /// Admits loopback, private, link-local and reserved destinations, and
    /// plaintext `http` to them; false unless setup made the endpoint for a
    /// local server.
    pub allow_local: bool,
    /// How its chat completions differ from the reference.
    pub dialect: Dialect,
}

/// Where an endpoint's requests go.
struct Target {
    url: Url,
    host: String,
    port: u16,
    https: bool,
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
        let joined = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let url = Url::parse(&joined).map_err(|error| EndpointError::Url(error.to_string()))?;
        let https = match url.scheme() {
            "https" => true,
            "http" if self.allow_local => false,
            other => return Err(EndpointError::Scheme(other.to_owned())),
        };
        let host = url
            .host_str()
            .ok_or_else(|| EndpointError::Url("it has no host".to_owned()))?
            .to_owned();
        let port = url
            .port_or_known_default()
            .ok_or_else(|| EndpointError::Url("it has no port".to_owned()))?;
        Ok(Target {
            url,
            host,
            port,
            https,
        })
    }
}

/// Why an endpoint cannot be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EndpointError {
    /// The base URL does not parse, or has no host.
    #[error("the endpoint's base URL is not a usable URL: {0}")]
    Url(String),
    /// The scheme is neither `https` nor, for a local endpoint, `http`.
    #[error("the endpoint's scheme `{0}` is not https, or http for a local server")]
    Scheme(String),
}

/// The adapter for one endpoint.
pub struct OpenAiCompatible {
    id: EndpointId,
    url: Url,
    host: String,
    port: u16,
    https: bool,
    credential: Option<Credential>,
    allow_local: bool,
    dialect: Dialect,
    capabilities: Capabilities,
    redactor: Arc<Redactor>,
}

impl OpenAiCompatible {
    /// The adapter for `endpoint`, whose models can do what `capabilities`
    /// says, screening requests with `redactor`.
    ///
    /// # Errors
    ///
    /// Returns [`EndpointError`] for a base URL that does not parse or has
    /// no host, and for a scheme other than `https`, or `http` with
    /// `allow_local`.
    pub fn new(
        endpoint: Endpoint,
        capabilities: Capabilities,
        redactor: Arc<Redactor>,
    ) -> Result<Self, EndpointError> {
        let Target {
            url,
            host,
            port,
            https,
        } = endpoint.target()?;
        Ok(Self {
            id: endpoint.id,
            url,
            host,
            port,
            https,
            credential: endpoint.credential,
            allow_local: endpoint.allow_local,
            dialect: endpoint.dialect,
            capabilities,
            redactor,
        })
    }

    /// A client that reaches only `destination`: pinned addresses, no proxy,
    /// no redirects, no transport retries and no pooled connections.
    fn client(
        &self,
        destination: &Destination,
        connect_timeout: Duration,
    ) -> Result<Client, Failed> {
        install_crypto_provider();
        Client::builder()
            .user_agent(concat!("oclank/", env!("CARGO_PKG_VERSION")))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            // A resend the transport makes on its own is a second request
            // the endpoint may bill; every attempt is the engine's.
            .retry(reqwest::retry::never())
            .https_only(self.https)
            .connect_timeout(connect_timeout)
            .pool_max_idle_per_host(0)
            .tls_backend_rustls()
            .resolve_to_addrs(destination.host(), destination.addresses())
            .build()
            .map_err(|_| {
                Box::new(ProviderError::Unsupported {
                    capability: "an HTTP client for this endpoint".to_owned(),
                })
            })
    }
}

static CRYPTO_PROVIDER: Once = Once::new();

/// Makes `ring` the process's TLS provider, once; one another part of the
/// process installed first stays, which is as safe.
fn install_crypto_provider() {
    CRYPTO_PROVIDER.call_once(|| {
        drop(rustls::crypto::ring::default_provider().install_default());
    });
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

    fn estimate_input_tokens(&self, request: &ModelRequest) -> TokenEstimate {
        let mut bytes: u64 = request
            .system
            .iter()
            .map(|block| block.text.len() as u64)
            .sum();
        for tool in &request.tools {
            let schema = serde_json::to_string(&tool.parameters).map_or(0, |json| json.len());
            bytes += (tool.name.len() + tool.description.len() + schema) as u64;
        }
        let mut images = 0;
        for block in request.messages.iter().flat_map(|message| &message.content) {
            bytes += match block {
                ContentBlock::Text { text }
                | ContentBlock::ReasoningSummary { text }
                | ContentBlock::ToolResult { text, .. } => text.len() as u64,
                ContentBlock::ToolUse { name, args, .. } => {
                    (name.len() + serde_json::to_string(args).map_or(0, |json| json.len())) as u64
                }
                ContentBlock::Image { .. } => {
                    images += 1;
                    0
                }
                ContentBlock::Opaque { .. } => 0,
            };
        }
        TokenEstimate {
            tokens: (bytes * TOKENS_PER_25_BYTES).div_ceil(25) + images * TOKENS_PER_IMAGE,
            exact: false,
        }
    }

    fn output_limit(&self, request: &ModelRequest) -> u32 {
        // Reasoning tokens count within the completion tokens.
        request.limits.max_output_tokens
    }

    fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'_, Result<StreamEvent, ProviderError>> {
        let exchange = Exchange {
            adapter: self,
            cancel,
            phase: Phase::Start(Box::new(request)),
            pending: VecDeque::new(),
        };
        Box::pin(futures_util::stream::unfold(exchange, Exchange::next))
    }
}

/// One request and its response, as the stream walks them.
struct Exchange<'a> {
    adapter: &'a OpenAiCompatible,
    cancel: CancellationToken,
    phase: Phase,
    /// Decoded items not yet yielded, a failure last.
    pending: VecDeque<Result<StreamEvent, ProviderError>>,
}

enum Phase {
    Start(Box<ModelRequest>),
    Reading(Box<Reading>),
    Ended,
}

/// A response being read.
struct Reading {
    response: Response,
    framer: Framer,
    decoder: Decoder,
    idle: Duration,
    deadline: Instant,
}

/// How a raced wait ended.
enum Raced<T> {
    Done(T),
    Cancelled,
    TimedOut,
}

/// Waits for `future` until `cancel` fires or `idle` passes, and never past
/// `deadline`.
async fn race<F: Future>(
    future: F,
    cancel: &CancellationToken,
    idle: Duration,
    deadline: Instant,
) -> Raced<F::Output> {
    let mut future = pin!(future);
    let mut cancelled = pin!(cancel.cancelled());
    let mut limit = pin!(sleep_until(deadline.min(Instant::now() + idle)));
    // The limit is checked before the operation, so one that is ready at
    // once cannot carry a response past its deadline.
    poll_fn(|cx| {
        if cancelled.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Raced::Cancelled);
        }
        if limit.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Raced::TimedOut);
        }
        future.as_mut().poll(cx).map(Raced::Done)
    })
    .await
}

/// A failure, boxed while it travels: the error type is large.
type Failed = Box<ProviderError>;

/// A transport failure after the request may have been sent.
fn transport(reason: &str, usage: UsageSeen) -> ProviderError {
    ProviderError::Transport {
        reason: reason.to_owned(),
        usage,
    }
}

const fn refused(reason: RefusedReason) -> ProviderError {
    ProviderError::Refused { reason }
}

/// The excerpt of an error body read whole: its first
/// [`MAX_EXCERPT_BYTES`], or [`WITHHELD`] when a body longer than that is
/// one the engine's presentation screen would withhold; and [`NOT_READ_WHOLE`] for
/// a body that broke off, went silent or ran past [`MAX_ERROR_BODY_BYTES`]
/// (`None`). A cut is made only in text checked whole, since a cut through a
/// known value, or a body that stops inside one, leaves a part of it that no
/// redaction recognizes.
fn excerpt(redactor: &Redactor, body: Option<&[u8]>) -> String {
    let Some(body) = body else {
        return NOT_READ_WHOLE.to_owned();
    };
    if body.len() > MAX_EXCERPT_BYTES
        && presentation_withheld(redactor, &String::from_utf8_lossy(body))
    {
        return WITHHELD.to_owned();
    }
    String::from_utf8_lossy(&body[..body.len().min(MAX_EXCERPT_BYTES)]).into_owned()
}

impl Exchange<'_> {
    async fn next(mut self) -> Option<(Result<StreamEvent, ProviderError>, Self)> {
        loop {
            if let Some(item) = self.pending.pop_front() {
                return Some((item, self));
            }
            self.phase = match std::mem::replace(&mut self.phase, Phase::Ended) {
                Phase::Ended => return None,
                Phase::Start(request) => match self.open(*request).await {
                    Ok(reading) => Phase::Reading(Box::new(reading)),
                    Err(error) => {
                        self.pending.push_back(Err(*error));
                        Phase::Ended
                    }
                },
                Phase::Reading(reading) => self.read(reading).await,
            };
        }
    }

    /// Builds, admits and sends the request, and returns its response once
    /// it is a success.
    async fn open(&self, request: ModelRequest) -> Result<Reading, Failed> {
        let adapter = self.adapter;
        let output_limit = adapter.output_limit(&request);
        let body = body(&request, adapter.dialect, output_limit, &adapter.redactor)
            .map_err(|error| Box::new(error.into()))?;
        let (idle, deadline) = (
            request.limits.idle_timeout,
            Instant::now() + request.limits.total_timeout,
        );
        let destination = self.admit(idle, deadline).await?;
        let mut post = adapter
            .client(&destination, idle)?
            .post(adapter.url.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "text/event-stream")
            .body(body);
        if let Some(credential) = &adapter.credential {
            post = post.bearer_auth(&credential.0);
        }
        let response = match race(post.send(), &self.cancel, idle, deadline).await {
            Raced::Done(Ok(response)) => response,
            // A connection that never opened carried no byte of the request.
            Raced::Done(Err(error)) if error.is_connect() => {
                return Err(Box::new(refused(RefusedReason::ConnectionRefused)));
            }
            Raced::Done(Err(_)) => {
                return Err(Box::new(transport(
                    "the request failed",
                    UsageSeen::default(),
                )));
            }
            Raced::TimedOut => {
                return Err(Box::new(transport(
                    "no response in time",
                    UsageSeen::default(),
                )));
            }
            Raced::Cancelled => return Err(Box::new(cancelled(UsageSeen::default()))),
        };
        if !response.status().is_success() {
            return Err(Box::new(self.status(response, idle, deadline).await));
        }
        Ok(Reading {
            response,
            framer: Framer::new(),
            decoder: Decoder::new(adapter.dialect.reasoning_delta_field),
            idle,
            deadline,
        })
    }

    /// Resolves the endpoint's host once and admits what it resolves to.
    async fn admit(&self, idle: Duration, deadline: Instant) -> Result<Destination, Failed> {
        let adapter = self.adapter;
        let resolved = destination::resolve(
            &adapter.host,
            adapter.port,
            adapter.https,
            adapter.allow_local,
        );
        match race(resolved, &self.cancel, idle, deadline).await {
            Raced::Done(Ok(destination)) => Ok(destination),
            Raced::Done(Err(Refusal::Unresolved { .. })) | Raced::TimedOut => {
                Err(Box::new(refused(RefusedReason::Resolution)))
            }
            Raced::Done(Err(Refusal::NotGlobal { .. } | Refusal::Plaintext { .. })) => {
                Err(Box::new(refused(RefusedReason::Destination)))
            }
            Raced::Cancelled => Err(Box::new(cancelled(UsageSeen::default()))),
        }
    }

    /// The failure a non-success status stands for, with a bounded excerpt
    /// of its body; redirects are among them, never followed.
    async fn status(
        &self,
        mut response: Response,
        idle: Duration,
        deadline: Instant,
    ) -> ProviderError {
        let code = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let mut body = Vec::new();
        let whole = loop {
            match race(response.chunk(), &self.cancel, idle, deadline).await {
                Raced::Done(Ok(Some(bytes)))
                    if body.len() + bytes.len() <= MAX_ERROR_BODY_BYTES =>
                {
                    body.extend_from_slice(&bytes);
                }
                Raced::Done(Ok(None)) => break true,
                Raced::Cancelled => return cancelled(UsageSeen::default()),
                // The status stands; a body that ran long, broke off or went
                // silent gives no excerpt.
                Raced::Done(Ok(Some(_)) | Err(_)) | Raced::TimedOut => break false,
            }
        };
        ProviderError::Status {
            code,
            retry_after,
            body_excerpt: excerpt(&self.adapter.redactor, whole.then_some(body.as_slice())),
            usage: UsageSeen::default(),
        }
    }

    /// Reads the next chunk and queues what it decodes to; the response ends
    /// at `[DONE]`, at its end, or at a failure, which is queued last.
    async fn read(&mut self, mut reading: Box<Reading>) -> Phase {
        let (idle, deadline) = (reading.idle, reading.deadline);
        let failure = match race(reading.response.chunk(), &self.cancel, idle, deadline).await {
            Raced::Done(Ok(Some(bytes))) => bytes
                .chunks(MAX_CHUNK_BYTES)
                .find_map(|piece| self.decode(&mut reading, piece).err())
                .map(|reason| invalid(reason, &reading.decoder)),
            Raced::Done(Ok(None)) => self
                .finish(&mut reading)
                .err()
                .map(|reason| invalid(reason, &reading.decoder)),
            Raced::Done(Err(_)) => Some(transport(
                "the response broke off",
                reading.decoder.usage_seen(),
            )),
            Raced::TimedOut => Some(transport(
                "the response went silent",
                reading.decoder.usage_seen(),
            )),
            Raced::Cancelled => Some(cancelled(reading.decoder.usage_seen())),
        };
        if let Some(failure) = failure {
            self.pending.push_back(Err(failure));
            return Phase::Ended;
        }
        // Nothing after `[DONE]` can change the outcome, so the response is
        // not read further.
        if reading.decoder.is_done() {
            Phase::Ended
        } else {
            Phase::Reading(reading)
        }
    }

    /// Frames and decodes one piece of at most a chunk, queuing every event
    /// before any failure. Nothing after `[DONE]` is a failure, so the
    /// outcome does not depend on where the reads fall.
    fn decode(&mut self, reading: &mut Reading, piece: &[u8]) -> Result<(), InvalidReason> {
        if reading.decoder.is_done() {
            return Ok(());
        }
        let mut completed = Vec::new();
        let framed = reading.framer.push(piece, &mut completed);
        for frame in completed {
            let events = reading.decoder.frame(frame)?;
            self.pending.extend(events.into_iter().map(Ok));
            if reading.decoder.is_done() {
                return Ok(());
            }
        }
        framed
    }

    /// Ends the response at its end: a last frame, then `[DONE]` or not.
    fn finish(&mut self, reading: &mut Reading) -> Result<(), InvalidReason> {
        if let Some(frame) = reading.framer.finish()?
            && !reading.decoder.is_done()
        {
            let events = reading.decoder.frame(frame)?;
            self.pending.extend(events.into_iter().map(Ok));
        }
        reading.decoder.end()
    }
}

const fn cancelled(usage: UsageSeen) -> ProviderError {
    ProviderError::Cancelled { usage }
}

fn invalid(reason: InvalidReason, decoder: &Decoder) -> ProviderError {
    ProviderError::InvalidDelivery {
        reason,
        usage: decoder.usage_seen(),
    }
}

#[cfg(test)]
mod tests;
