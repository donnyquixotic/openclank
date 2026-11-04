//! An offline endpoint that answers every request with the user's last
//! message, free of charge, so the whole pipeline can be tried without a
//! network or a key.

use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_core::Stream;
use oclank_core::provider::{
    BoxStream, Cache, Capabilities, ContentBlock, EndpointId, IdError, MessageRole, ModelId,
    ModelRequest, PendingUsage, Prices, Protocol, Provider, ProviderError, Reasoning, StopReason,
    StreamEvent, TokenEstimate, UsageSeen,
};
use oclank_core::record::Money;
use tokio_util::sync::CancellationToken;

/// The bytes of text one token stands for in the echo's own count.
const BYTES_PER_TOKEN: usize = 4;

/// The endpoint that repeats the user's last message.
#[derive(Debug)]
pub struct Echo {
    endpoint: EndpointId,
}

impl Echo {
    /// The endpoint's name in bindings and records.
    pub const ENDPOINT: &str = "echo";

    /// The one model it serves.
    pub const MODEL: &str = "echo";

    /// The echo endpoint.
    ///
    /// # Errors
    ///
    /// Returns [`IdError`] only if [`Echo::ENDPOINT`] were not an endpoint
    /// identifier, which a test of the crate rules out.
    pub fn new() -> Result<Self, IdError> {
        Ok(Self {
            endpoint: Self::ENDPOINT.parse()?,
        })
    }

    /// What it charges: nothing.
    #[must_use]
    pub const fn prices() -> Prices {
        Prices {
            input: Money::ZERO,
            output: Money::ZERO,
            cache_read: None,
            cache_write: None,
        }
    }
}

/// The tokens `bytes` of text count as, rounded up.
const fn tokens(bytes: usize) -> u64 {
    bytes.div_ceil(BYTES_PER_TOKEN) as u64
}

/// The text of the request's last user message.
fn last_user_text(request: &ModelRequest) -> String {
    request
        .messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User)
        .map(|message| {
            message
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// `text` within `max_tokens` of output, cut at a character boundary, and
/// the stop that says whether it was cut.
fn within_limit(mut text: String, max_tokens: u32) -> (String, StopReason) {
    let max_bytes = usize::try_from(max_tokens)
        .unwrap_or(usize::MAX)
        .saturating_mul(BYTES_PER_TOKEN);
    if text.len() <= max_bytes {
        return (text, StopReason::End);
    }
    text.truncate(text.floor_char_boundary(max_bytes));
    (text, StopReason::MaxTokens)
}

impl Provider for Echo {
    fn endpoint(&self) -> &EndpointId {
        &self.endpoint
    }

    fn protocol(&self) -> Protocol {
        Protocol::OpenAiCompatible
    }

    fn capabilities(&self, _: &ModelId) -> Capabilities {
        Capabilities {
            tools: false,
            images: false,
            reasoning: Reasoning::None,
            cache: Cache::None,
            max_context: 1_000_000,
            max_output: 1_000_000,
        }
    }

    fn estimate_input_tokens(&self, request: &ModelRequest) -> TokenEstimate {
        let system: usize = request.system.iter().map(|block| block.text.len()).sum();
        let messages: usize = request
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .map(|block| match block {
                ContentBlock::Text { text }
                | ContentBlock::ReasoningSummary { text }
                | ContentBlock::ToolResult { text, .. } => text.len(),
                ContentBlock::Image { .. }
                | ContentBlock::ToolUse { .. }
                | ContentBlock::Opaque { .. } => 0,
            })
            .sum();
        TokenEstimate {
            tokens: tokens(system + messages),
            exact: true,
        }
    }

    fn output_limit(&self, request: &ModelRequest) -> u32 {
        request.limits.max_output_tokens
    }

    fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'_, Result<StreamEvent, ProviderError>> {
        let (text, stop) = within_limit(last_user_text(&request), request.limits.max_output_tokens);
        let usage = PendingUsage {
            input: Some(self.estimate_input_tokens(&request).tokens),
            output: Some(tokens(text.len())),
            cache_read: None,
            cache_write: None,
        };
        let events = VecDeque::from([
            StreamEvent::Started { response_id: None },
            StreamEvent::TextDelta(text),
            StreamEvent::Stop(stop),
            StreamEvent::Usage {
                usage,
                is_final: true,
            },
            StreamEvent::Done,
        ]);
        Box::pin(Echoed { events, cancel })
    }
}

/// The events of one echoed response, ended early by a cancel.
struct Echoed {
    events: VecDeque<StreamEvent>,
    cancel: CancellationToken,
}

impl Stream for Echoed {
    type Item = Result<StreamEvent, ProviderError>;

    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.cancel.is_cancelled() && !this.events.is_empty() {
            this.events.clear();
            let usage = UsageSeen::default();
            return Poll::Ready(Some(Err(ProviderError::Cancelled { usage })));
        }
        Poll::Ready(this.events.pop_front().map(Ok))
    }
}

#[cfg(test)]
mod tests;
