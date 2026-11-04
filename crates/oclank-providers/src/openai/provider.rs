//! The `openai_compatible` adapter: one chat-completions request per
//! attempt, sent to an admitted, pinned destination over TLS unless the
//! endpoint allows a local plaintext service, its credential in the
//! `Authorization` header and nowhere else, and its response read in bounded
//! chunks through the framer and the decoder. The adapter never retries:
//! every failure is reported as the variant that says what it proves.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use oclank_core::provider::{
    BoxStream, Capabilities, ContentBlock, EndpointId, InvalidReason, ModelId, ModelRequest,
    Protocol, Provider, ProviderError, RefusedReason, StreamEvent, TokenEstimate, UsageSeen,
};
use oclank_core::redact::Redactor;
use reqwest::Response;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{Decoder, Dialect, body};
use crate::http::{
    Credential, EndpointError, Failed, Raced, Target, cancelled, race, refused, status_failure,
    transport,
};
use crate::sse::{Framer, MAX_CHUNK_BYTES};

/// Text bytes a token stands for in the estimate, as a ratio of 2.5, with a
/// 20 percent margin on top: twelve tokens per twenty-five bytes.
const TOKENS_PER_25_BYTES: u64 = 12;

/// What an image adds to the estimate.
const TOKENS_PER_IMAGE: u64 = 1600;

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
        Target::new(&self.base_url, "chat/completions", self.allow_local)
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
        Ok(Self {
            target: endpoint.target()?,
            id: endpoint.id,
            credential: endpoint.credential,
            dialect: endpoint.dialect,
            capabilities,
            redactor,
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
        let destination = adapter.target.admit(&self.cancel, idle, deadline).await?;
        let mut post = adapter
            .target
            .client(&destination, idle)?
            .post(adapter.target.url.clone())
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
            let failure =
                status_failure(response, &adapter.redactor, &self.cancel, idle, deadline).await;
            return Err(Box::new(failure));
        }
        Ok(Reading {
            response,
            framer: Framer::new(),
            decoder: Decoder::new(adapter.dialect.reasoning_delta_field),
            idle,
            deadline,
        })
    }

    /// Reads the next chunk and queues what it decodes to; the response ends
    /// at `[DONE]`, at its end, or at a failure, which is queued last.
    async fn read(&mut self, mut reading: Box<Reading>) -> Phase {
        let (idle, deadline) = (reading.idle, reading.deadline);
        let failure = match race(reading.response.chunk(), &self.cancel, idle, deadline).await {
            Raced::Done(Ok(Some(bytes))) => bytes
                .chunks(MAX_CHUNK_BYTES)
                .try_for_each(|piece| self.decode(&mut reading, piece))
                .err()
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

fn invalid(reason: InvalidReason, decoder: &Decoder) -> ProviderError {
    ProviderError::InvalidDelivery {
        reason,
        usage: decoder.usage_seen(),
    }
}

#[cfg(test)]
mod tests;
