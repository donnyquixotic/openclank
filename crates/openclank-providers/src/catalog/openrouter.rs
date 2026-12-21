//! OpenRouter's public list of models, the catalog's refresh: how it is
//! downloaded, within a bound and a deadline and with no key, and how each
//! model it lists becomes an entry on the `openrouter` endpoint.

use std::time::Duration;

use openclank_core::provider::{EndpointId, ModelId, ModelRef, Prices, Reasoning, Tier};
use openclank_core::record::Money;
use reqwest::header::ACCEPT;
use serde::Deserialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{CatalogEntry, CatalogError};
use crate::Proxy;
use crate::http::{Raced, Target, race};

/// The endpoint the listed models are on.
const ENDPOINT: &str = "openrouter";

/// The models OpenRouter caches only when the request asks: Anthropic's.
const CACHED_WHEN_ASKED: &str = "anthropic/";

/// Where the list is.
const BASE_URL: &str = "https://openrouter.ai/api/v1";

/// The most bytes of the list read: room for several times today's.
const MAX_LISTING_BYTES: usize = 16 * 1024 * 1024;

/// The longest the whole download may take.
const DEADLINE: Duration = Duration::from_secs(60);

/// Why the list was not downloaded.
#[derive(Debug, thiserror::Error)]
pub enum RefreshError {
    #[error("OpenRouter could not be reached")]
    Unreachable,
    #[error("OpenRouter answered {0}")]
    Status(u16),
    #[error("OpenRouter's list did not arrive in time")]
    TimedOut,
    #[error("OpenRouter's list passes {} MiB", MAX_LISTING_BYTES / (1024 * 1024))]
    TooLarge,
    #[error("OpenRouter's list is not text")]
    NotText,
}

/// Downloads OpenRouter's list of models through `proxy`.
///
/// # Errors
///
/// Returns [`RefreshError`] when the list cannot be reached, is refused,
/// is too slow or too large, or is not text.
pub async fn download(proxy: &Proxy) -> Result<String, RefreshError> {
    let target = Target::new(BASE_URL, "models").map_err(|_| RefreshError::Unreachable)?;
    let client = Target::client(DEADLINE, proxy).map_err(|_| RefreshError::Unreachable)?;
    let deadline = Instant::now() + DEADLINE;
    let cancel = CancellationToken::new();
    let send = client
        .get(target.url)
        .header(ACCEPT, "application/json")
        .send();
    let mut response = match race(send, &cancel, deadline).await {
        Raced::Done(Ok(response)) => response,
        Raced::Done(Err(_)) | Raced::Cancelled => return Err(RefreshError::Unreachable),
        Raced::TimedOut => return Err(RefreshError::TimedOut),
    };
    if !response.status().is_success() {
        return Err(RefreshError::Status(response.status().as_u16()));
    }
    let mut body = Vec::new();
    loop {
        match race(response.chunk(), &cancel, deadline).await {
            Raced::Done(Ok(Some(bytes))) => {
                if body.len() + bytes.len() > MAX_LISTING_BYTES {
                    return Err(RefreshError::TooLarge);
                }
                body.extend_from_slice(&bytes);
            }
            Raced::Done(Ok(None)) => break,
            Raced::Done(Err(_)) | Raced::Cancelled => return Err(RefreshError::Unreachable),
            Raced::TimedOut => return Err(RefreshError::TimedOut),
        }
    }
    String::from_utf8(body).map_err(|_| RefreshError::NotText)
}

/// The list as the API returns it; every field not read is ignored.
#[derive(Deserialize)]
struct Listing {
    data: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    name: String,
    #[serde(default)]
    context_length: Option<u32>,
    #[serde(default)]
    pricing: Option<Pricing>,
    #[serde(default)]
    top_provider: Option<TopProvider>,
    #[serde(default)]
    architecture: Option<Architecture>,
    #[serde(default)]
    supported_parameters: Vec<String>,
    #[serde(default)]
    hugging_face_id: Option<String>,
}

/// Dollars per token, as decimal text; a negative price means the model's
/// price depends on where it is routed.
#[derive(Deserialize)]
struct Pricing {
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    completion: Option<String>,
    #[serde(default)]
    input_cache_read: Option<String>,
    #[serde(default)]
    input_cache_write: Option<String>,
    #[serde(default)]
    overrides: Vec<Override>,
}

/// Prices that replace the model's under a condition; only a prompt size
/// is read, and an override for times of day is passed over.
#[derive(Deserialize)]
struct Override {
    #[serde(default)]
    min_prompt_tokens: Option<u64>,
    #[serde(flatten)]
    pricing: Pricing,
}

#[derive(Deserialize)]
struct TopProvider {
    #[serde(default)]
    max_completion_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct Architecture {
    #[serde(default)]
    input_modalities: Vec<String>,
}

/// The entries `listing` describes, on the `openrouter` endpoint.
pub(super) fn entries(listing: &str) -> Result<Vec<CatalogEntry>, CatalogError> {
    let listing: Listing =
        serde_json::from_str(listing).map_err(|error| CatalogError::Refresh(error.to_string()))?;
    let endpoint: EndpointId =
        ENDPOINT
            .parse()
            .map_err(|error: openclank_core::provider::IdError| {
                CatalogError::Refresh(error.to_string())
            })?;
    Ok(listing
        .data
        .into_iter()
        .filter_map(|listed| listed.entry(&endpoint))
        .collect())
}

impl Listed {
    /// The entry for this model, or `None` for one without a usable id or
    /// window. Without an output cap of its own, the window is its cap.
    fn entry(self, endpoint: &EndpointId) -> Option<CatalogEntry> {
        let model: ModelId = self.id.parse().ok()?;
        let cache_requested = model.as_str().starts_with(CACHED_WHEN_ASKED);
        let context = self.context_length.filter(|&context| context > 0)?;
        let has = |parameter: &str| {
            self.supported_parameters
                .iter()
                .any(|held| held == parameter)
        };
        Some(CatalogEntry {
            model: ModelRef {
                endpoint: endpoint.clone(),
                model,
            },
            max_output: self
                .top_provider
                .and_then(|top| top.max_completion_tokens)
                .filter(|&cap| cap > 0)
                .unwrap_or(context),
            context,
            prices: self.pricing.as_ref().and_then(Pricing::prices),
            images: self.architecture.is_some_and(|architecture| {
                architecture
                    .input_modalities
                    .iter()
                    .any(|kind| kind == "image")
            }),
            tools: has("tools"),
            reasoning: if has("reasoning") || has("reasoning_effort") {
                Reasoning::Effort
            } else {
                Reasoning::None
            },
            open_weight: self.hugging_face_id.is_some_and(|id| !id.is_empty()),
            recommended: false,
            cache_requested,
            name: self.name,
        })
    }
}

impl Pricing {
    /// The prices per million tokens, with a tier for each prompt size
    /// that changes them, or `None` when the input or output price is
    /// missing, negative or not a decimal.
    fn prices(&self) -> Option<Prices> {
        let tiers = self.overrides.iter().filter_map(|tier| {
            Some(Tier {
                above: tier.min_prompt_tokens?.checked_sub(1)?,
                prices: tier.pricing.prices()?,
            })
        });
        Some(Prices {
            input: per_million(self.prompt.as_deref()?)?,
            output: per_million(self.completion.as_deref()?)?,
            cache_read: self.input_cache_read.as_deref().and_then(per_million),
            cache_write: self.input_cache_write.as_deref().and_then(per_million),
            tiers: tiers.collect(),
        })
    }
}

/// A price per token, as decimal text, per million tokens: the decimal
/// point moved six places, so no digit is lost. `None` for anything but a
/// plain non-negative decimal, or one finer than money keeps.
fn per_million(per_token: &str) -> Option<Money> {
    let (whole, fraction) = per_token.split_once('.').unwrap_or((per_token, ""));
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let padded = format!("{fraction:0<6}");
    let (moved, rest) = padded.split_at(6);
    let shifted = if rest.is_empty() {
        format!("{whole}{moved}")
    } else {
        format!("{whole}{moved}.{rest}")
    };
    shifted.parse().ok()
}

#[cfg(test)]
mod tests;
