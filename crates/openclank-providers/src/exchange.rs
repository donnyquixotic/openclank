//! One request and its streamed response, as every HTTP adapter walks them:
//! the request is sent under the request's limits and the cancel, a
//! non-success status becomes its failure, and the response is read chunk
//! by chunk through the framer and the protocol's decoder. What the
//! protocols differ in, the request they send and how they decode a frame,
//! is all each adapter supplies.

use std::collections::VecDeque;
use std::time::Duration;

use openclank_core::provider::{
    BoxStream, InvalidReason, ModelRequest, ProviderError, StreamEvent, UsageSeen,
};
use openclank_core::redact::Redactor;
use reqwest::{RequestBuilder, Response};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::http::{
    Failed, Raced, cancelled, excerpt, race, status_failure, transport, unreachable,
};
use crate::sse::{Frame, Framer};

/// What one adapter sends and how it reads what comes back.
pub(crate) trait Wire: Sync {
    type Decoder: Decode + Send + Sync;

    /// The request `request` stands for, ready to send, with the key in
    /// its one header, and the decoder for its response.
    fn prepare(&self, request: &ModelRequest) -> Result<(RequestBuilder, Self::Decoder), Failed>;

    /// The keys the error excerpts are redacted with.
    fn redactor(&self) -> &Redactor;
}

/// Why a frame ends the response.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Broken {
    Invalid(InvalidReason),
    /// A failure the endpoint reported inside its reply, as the HTTP status
    /// that would have said the same, with the endpoint's message.
    Reported {
        code: u16,
        message: String,
    },
}

#[cfg(test)]
impl Broken {
    /// The protocol violation this is, for a test that expects one.
    pub(crate) fn invalid(self) -> InvalidReason {
        match self {
            Self::Invalid(reason) => reason,
            Self::Reported { .. } => panic!("a reported failure: {self:?}"),
        }
    }
}

impl From<InvalidReason> for Broken {
    fn from(reason: InvalidReason) -> Self {
        Self::Invalid(reason)
    }
}

/// Turns one protocol's frames into stream events, in wire order.
pub(crate) trait Decode {
    /// The events one frame stands for, or why it ends the response.
    fn frame(&mut self, frame: Frame) -> Result<Vec<StreamEvent>, Broken>;

    /// Whether the response has ended, after which nothing can change it.
    fn is_done(&self) -> bool;

    /// Checks that the response ended before the stream did.
    fn end(&self) -> Result<(), InvalidReason>;

    /// The usage seen so far: what a failure of the stream carries.
    fn usage_seen(&self) -> UsageSeen;
}

/// Streams the response `wire` gets for `request`, honoring `cancel` at
/// every await.
pub(crate) fn stream<W: Wire>(
    wire: &W,
    request: ModelRequest,
    cancel: CancellationToken,
) -> BoxStream<'_, Result<StreamEvent, ProviderError>> {
    let exchange = Exchange {
        wire,
        cancel,
        phase: Phase::Start(Box::new(request)),
        pending: VecDeque::new(),
    };
    Box::pin(futures_util::stream::unfold(exchange, Exchange::next))
}

/// One request and its response, as the stream walks them.
struct Exchange<'a, W: Wire> {
    wire: &'a W,
    cancel: CancellationToken,
    phase: Phase<W::Decoder>,
    /// Decoded items not yet yielded, a failure last.
    pending: VecDeque<Result<StreamEvent, ProviderError>>,
}

enum Phase<D> {
    Start(Box<ModelRequest>),
    Reading(Box<Reading<D>>),
    Ended,
}

/// A response being read.
struct Reading<D> {
    response: Response,
    framer: Framer,
    decoder: D,
    idle: Duration,
    deadline: Instant,
}

impl<W: Wire> Exchange<'_, W> {
    async fn next(mut self) -> Option<(Result<StreamEvent, ProviderError>, Self)> {
        loop {
            if let Some(item) = self.pending.pop_front() {
                return Some((item, self));
            }
            self.phase = match std::mem::replace(&mut self.phase, Phase::Ended) {
                Phase::Ended => return None,
                Phase::Start(request) => match self.open(&request).await {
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

    /// Sends the request and returns its response once it is a success.
    async fn open(&self, request: &ModelRequest) -> Result<Reading<W::Decoder>, Failed> {
        let (post, decoder) = self.wire.prepare(request)?;
        let (idle, deadline) = (
            request.limits.idle_timeout,
            Instant::now() + request.limits.total_timeout,
        );
        let response = match race(post.send(), &self.cancel, idle, deadline).await {
            Raced::Done(Ok(response)) => response,
            // A connection that never opened, refused or unresolved, carried
            // no byte of the request.
            Raced::Done(Err(error)) if error.is_connect() => {
                return Err(Box::new(unreachable(&error)));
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
                status_failure(response, self.wire.redactor(), &self.cancel, idle, deadline).await;
            return Err(Box::new(failure));
        }
        Ok(Reading {
            response,
            framer: Framer::new(),
            decoder,
            idle,
            deadline,
        })
    }

    /// Reads the next chunk and queues what it decodes to; the response ends
    /// where the decoder says, at its end, or at a failure, which is queued
    /// last.
    async fn read(&mut self, mut reading: Box<Reading<W::Decoder>>) -> Phase<W::Decoder> {
        let (idle, deadline) = (reading.idle, reading.deadline);
        let failure = match race(reading.response.chunk(), &self.cancel, idle, deadline).await {
            Raced::Done(Ok(Some(bytes))) => self
                .decode(&mut reading, &bytes)
                .err()
                .map(|broken| self.failure(broken, &reading.decoder)),
            Raced::Done(Ok(None)) => self
                .finish(&mut reading)
                .err()
                .map(|broken| self.failure(broken, &reading.decoder)),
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
        // Nothing after the end can change the outcome, so the response is
        // not read further.
        if reading.decoder.is_done() {
            Phase::Ended
        } else {
            Phase::Reading(reading)
        }
    }

    /// Frames and decodes one piece of at most a chunk, queuing every event
    /// before any failure. Nothing after the end is a failure, so the
    /// outcome does not depend on where the reads fall.
    fn decode(&mut self, reading: &mut Reading<W::Decoder>, piece: &[u8]) -> Result<(), Broken> {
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
        Ok(framed?)
    }

    /// Ends the response at the stream's end: a last frame, then the
    /// decoder's check that the response ended.
    fn finish(&mut self, reading: &mut Reading<W::Decoder>) -> Result<(), Broken> {
        if let Some(frame) = reading.framer.finish()?
            && !reading.decoder.is_done()
        {
            let events = reading.decoder.frame(frame)?;
            self.pending.extend(events.into_iter().map(Ok));
        }
        Ok(reading.decoder.end()?)
    }

    /// The failure `broken` stands for: a reported one as its status, with
    /// the message redacted and cut as an error body's excerpt is.
    fn failure(&self, broken: Broken, decoder: &impl Decode) -> ProviderError {
        let usage = decoder.usage_seen();
        match broken {
            Broken::Invalid(reason) => ProviderError::InvalidDelivery { reason, usage },
            Broken::Reported { code, message } => ProviderError::Status {
                code,
                retry_after: None,
                body_excerpt: excerpt(self.wire.redactor(), Some(message.as_bytes())),
                usage,
            },
        }
    }
}
