//! The trait an adapter implements, what it declares it can do, how it
//! fails, and the engine's rules for what each failure does to a
//! reservation and whether it is retried. An adapter never retries,
//! reserves or decides; it translates one wire protocol and reports.

use std::pin::Pin;
use std::time::Duration;

use futures_core::Stream;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::Protocol;
use super::id::{EndpointId, ModelId};
use super::request::ModelRequest;
use super::stream::StreamEvent;
use super::usage::UsageSeen;
use crate::record::Accounting;

/// A boxed stream an adapter returns.
pub type BoxStream<'a, T> = Pin<Box<dyn Stream<Item = T> + Send + 'a>>;

/// Talks to one endpoint over one wire protocol.
pub trait Provider: Send + Sync {
    /// The endpoint this adapter serves.
    fn endpoint(&self) -> &EndpointId;

    /// The wire protocol it speaks.
    fn protocol(&self) -> Protocol;

    /// What the protocol supports for `model`; the engine uses the
    /// intersection with what the catalog says the model supports.
    fn capabilities(&self, model: &ModelId) -> Capabilities;

    /// The input tokens `request` will take.
    fn estimate_input_tokens(&self, request: &ModelRequest) -> TokenEstimate;

    /// The billable output limit the adapter will serialize for `request`:
    /// the output tokens plus any thinking budget that counts against them.
    /// It never serializes more.
    fn output_limit(&self, request: &ModelRequest) -> u32;

    /// Sends `request` and streams the response in wire order, honoring
    /// `cancel` at every await.
    fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'_, Result<StreamEvent, ProviderError>>;
}

/// What a protocol and model can take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub tools: bool,
    pub images: bool,
    pub reasoning: Reasoning,
    pub cache: Cache,
    /// In tokens.
    pub max_context: u32,
    /// In tokens, the thinking budget included where it counts.
    pub max_output: u32,
}

/// How a model is told how hard to reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reasoning {
    None,
    /// An effort level.
    Effort,
    /// A token budget.
    Budget,
}

/// How a prompt prefix is cached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cache {
    None,
    /// By the endpoint, with nothing in the request.
    Automatic,
    /// At the breakpoints the request marks.
    Breakpoints,
}

/// An estimate of a request's input tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenEstimate {
    pub tokens: u64,
    /// From a tokenizer rather than a byte heuristic.
    pub exact: bool,
}

/// How a request failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// Proven to fail before any byte left the host.
    #[error("the request was refused before it was sent: {reason:?}")]
    Refused { reason: RefusedReason },
    /// The request needs something the adapter or model lacks; raised
    /// before sending.
    #[error("the model does not support {capability}")]
    Unsupported { capability: String },
    /// A non-success HTTP status to a transmitted request.
    #[error("the endpoint answered {code}")]
    Status {
        code: u16,
        /// As the endpoint asked, before the engine's cap.
        retry_after: Option<Duration>,
        /// Redacted, and bounded by the adapter.
        body_excerpt: String,
        usage: UsageSeen,
    },
    /// Timeout, reset or TLS failure after the request was sent.
    #[error("the connection failed after sending: {reason}")]
    Transport { reason: String, usage: UsageSeen },
    /// The stream violated the protocol or a bound.
    #[error("the endpoint broke the stream: {reason:?}")]
    InvalidDelivery {
        reason: InvalidReason,
        usage: UsageSeen,
    },
    /// The token fired mid-flight.
    #[error("the request was cancelled")]
    Cancelled { usage: UsageSeen },
}

/// Why a request was refused before it left the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusedReason {
    /// The connection was refused; retryable.
    ConnectionRefused,
    /// The host name did not resolve; retryable.
    Resolution,
    /// The destination policy forbids the address.
    Destination,
    /// The request body passes its 4 MiB bound.
    RequestTooLarge,
    /// The request carried a known credential value or pattern.
    CredentialInRequest,
}

/// How a stream broke its contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidReason {
    /// An event out of order, or an error inside a success stream.
    Protocol,
    /// A completion passed a semantic bound.
    Oversized,
    OversizedStream,
    OversizedFrame,
    EofBeforeDone,
    DataAfterDone,
}

/// The statuses worth another attempt when nothing was accepted.
const RETRYABLE_STATUS: [u16; 7] = [408, 429, 500, 502, 503, 504, 529];

/// The most attempts one request operation makes.
pub const MAX_ATTEMPTS: u32 = 3;

/// The longest the engine's own backoff waits before a retry.
const BACKOFF_CAP: Duration = Duration::from_secs(20);

/// The longest `retry_after` the engine waits out; an endpoint that asks
/// for longer is not retried.
const RETRY_AFTER_CAP: Duration = Duration::from_secs(30);

impl ProviderError {
    /// The usage the failed request saw; empty for one never sent.
    #[must_use]
    pub fn usage(&self) -> UsageSeen {
        match self {
            Self::Refused { .. } | Self::Unsupported { .. } => UsageSeen::default(),
            Self::Status { usage, .. }
            | Self::Transport { usage, .. }
            | Self::InvalidDelivery { usage, .. }
            | Self::Cancelled { usage } => *usage,
        }
    }

    /// What becomes of the reservation: released only for a request
    /// proven never to have left the host, settled when the final usage is
    /// reported, and otherwise uncertain, because no status proves that a
    /// transmitted request was not billed.
    #[must_use]
    pub fn accounting(&self) -> Accounting {
        match self {
            Self::Refused { .. } | Self::Unsupported { .. } => Accounting::Released,
            Self::Status { .. }
            | Self::Transport { .. }
            | Self::InvalidDelivery { .. }
            | Self::Cancelled { .. } => {
                if self.usage().settled().reported {
                    Accounting::Settled
                } else {
                    Accounting::Uncertain
                }
            }
        }
    }

    /// Whether the table allows another attempt, given whether anything of
    /// the response was accepted; the attempt count is the caller's.
    #[must_use]
    pub fn retryable(&self, accepted: bool) -> bool {
        match self {
            Self::Refused { reason } => matches!(
                reason,
                RefusedReason::ConnectionRefused | RefusedReason::Resolution
            ),
            Self::Status { code, .. } => !accepted && RETRYABLE_STATUS.contains(code),
            Self::Transport { .. } => !accepted,
            Self::Unsupported { .. } | Self::InvalidDelivery { .. } | Self::Cancelled { .. } => {
                false
            }
        }
    }

    /// How long to wait before attempt `next` (from 2), or `None` when
    /// there is none: past [`MAX_ATTEMPTS`], or when the endpoint asks for
    /// longer than the engine honors. `jitter` is uniform in −1 to 1 and
    /// moves the backoff by up to thirty percent; an endpoint's
    /// `retry_after` is taken as it is.
    #[must_use]
    pub fn retry_delay(&self, next: u32, jitter: f64) -> Option<Duration> {
        if !(2..=MAX_ATTEMPTS).contains(&next) {
            return None;
        }
        if let Self::Status {
            retry_after: Some(asked),
            ..
        } = self
        {
            return (*asked <= RETRY_AFTER_CAP).then_some(*asked);
        }
        let base = Duration::from_secs(1) * 2_u32.pow(next - 2);
        let factor = 1.0 + 0.3 * jitter.clamp(-1.0, 1.0);
        Some(base.mul_f64(factor).min(BACKOFF_CAP))
    }
}

#[cfg(test)]
mod tests;
