//! The trait an adapter implements, what it declares it can do, how it
//! fails, and the engine's rules for whether a failure is retried. An
//! adapter never retries or decides; it translates one wire protocol and
//! reports.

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
    /// By the endpoint, when the request asks for it with one marker.
    Requested,
}

/// The most of an endpoint's error text a [`ProviderError::Status`] shows.
const SAID_CHARS: usize = 300;

/// `: ` and what the endpoint said, its start alone when it's long, or
/// nothing when it said nothing.
fn said(body_excerpt: &str) -> String {
    let text = body_excerpt.trim();
    if text.is_empty() {
        return String::new();
    }
    match text.char_indices().nth(SAID_CHARS) {
        Some((end, _)) => format!(": {}…", &text[..end]),
        None => format!(": {text}"),
    }
}

/// How a request failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// The connection never opened, so no byte of the request left the
    /// host.
    #[error("couldn't connect to {address}: {cause}")]
    Unreachable {
        /// `host:port`, without the path, which may carry a secret.
        address: String,
        /// In words, such as "connection refused".
        cause: String,
    },
    /// The request needs something the adapter or model lacks; raised
    /// before sending.
    #[error("the model does not support {capability}")]
    Unsupported { capability: String },
    /// A non-success HTTP status to a transmitted request.
    #[error("the endpoint answered {code}{}", said(body_excerpt))]
    Status {
        code: u16,
        /// As the endpoint asked, before the engine's cap; `Duration::MAX`
        /// when it asked for no retry.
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

/// How a stream broke its contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidReason {
    /// An event out of order, or an error inside a success stream.
    Protocol,
    /// A call's arguments passed their bound.
    Oversized,
    EofBeforeDone,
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
            Self::Unreachable { .. } | Self::Unsupported { .. } => UsageSeen::default(),
            Self::Status { usage, .. }
            | Self::Transport { usage, .. }
            | Self::InvalidDelivery { usage, .. }
            | Self::Cancelled { usage } => *usage,
        }
    }

    /// This error with `usage` in place of the usage it carries.
    #[must_use]
    pub(crate) fn with_usage(self, usage: UsageSeen) -> Self {
        match self {
            Self::Status {
                code,
                retry_after,
                body_excerpt,
                ..
            } => Self::Status {
                code,
                retry_after,
                body_excerpt,
                usage,
            },
            Self::Transport { reason, .. } => Self::Transport { reason, usage },
            Self::InvalidDelivery { reason, .. } => Self::InvalidDelivery { reason, usage },
            Self::Cancelled { .. } => Self::Cancelled { usage },
            unsent @ (Self::Unreachable { .. } | Self::Unsupported { .. }) => unsent,
        }
    }

    /// The failure in a few words, without the endpoint's own, for the line
    /// shown while another attempt waits.
    #[must_use]
    pub fn in_brief(&self) -> String {
        match self {
            Self::Unreachable { .. } => "couldn't connect".to_owned(),
            Self::Status { code, .. } => match code {
                408 => format!("timed out ({code})"),
                429 | 529 => format!("busy ({code})"),
                _ => format!("error ({code})"),
            },
            Self::Transport { reason, .. } => reason.clone(),
            Self::Unsupported { .. } | Self::InvalidDelivery { .. } | Self::Cancelled { .. } => {
                self.to_string()
            }
        }
    }

    /// Whether the retry policy allows another attempt, given whether anything of
    /// the response was accepted; the attempt count is the caller's.
    #[must_use]
    pub fn retryable(&self, accepted: bool) -> bool {
        match self {
            Self::Unreachable { .. } => true,
            Self::Status { code, .. } => !accepted && RETRYABLE_STATUS.contains(code),
            Self::Transport { .. } => !accepted,
            Self::Unsupported { .. } | Self::InvalidDelivery { .. } | Self::Cancelled { .. } => {
                false
            }
        }
    }

    /// Whether the endpoint asks for a longer wait than the engine honors.
    #[must_use]
    pub(crate) fn asks_too_long(&self) -> bool {
        matches!(self, Self::Status { retry_after: Some(asked), .. } if *asked > RETRY_AFTER_CAP)
    }

    /// How long to wait before attempt `next` (from 2), or `None` when
    /// there is none: past [`MAX_ATTEMPTS`], or when the endpoint asks for
    /// longer than the engine honors. `jitter` is uniform in −1 to 1 and
    /// moves the backoff by up to thirty percent; an endpoint's
    /// `retry_after` is taken as it is.
    #[must_use]
    pub fn retry_delay(&self, next: u32, jitter: f64) -> Option<Duration> {
        if !(2..=MAX_ATTEMPTS).contains(&next) || self.asks_too_long() {
            return None;
        }
        if let Self::Status {
            retry_after: Some(asked),
            ..
        } = self
        {
            return Some(*asked);
        }
        let base = Duration::from_secs(1) * 2_u32.pow(next - 2);
        let factor = 1.0 + 0.3 * jitter.clamp(-1.0, 1.0);
        Some(base.mul_f64(factor).min(BACKOFF_CAP))
    }
}

#[cfg(test)]
mod tests;
