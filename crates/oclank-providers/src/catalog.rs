//! The model catalog's built-in seed: the endpoints setup offers, and a
//! curated shortlist of models on each with their prices, limits and
//! capabilities, keyed by endpoint and model. The seed is data embedded at
//! build time; the code reads it and never names a provider or a model.

use std::collections::BTreeSet;

use oclank_core::provider::{
    Cache, Capabilities, EndpointId, ModelId, ModelRef, Prices, Protocol, Reasoning,
};
use oclank_core::record::Money;
use serde::Deserialize;

use crate::openai::Dialect;

/// The seed as it ships.
const SEED: &str = include_str!("catalog/seed.toml");

/// The endpoints setup offers and the models the catalog describes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    presets: Vec<Preset>,
    models: Vec<CatalogEntry>,
}

/// An endpoint setup can offer, with the fields setup copies into the
/// configuration.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub id: EndpointId,
    /// How setup lists it.
    pub name: String,
    pub protocol: Protocol,
    /// `None` where setup asks for one.
    pub base_url: Option<String>,
    pub key: KeyNeed,
    /// The environment variable setup suggests for the key.
    pub key_env: Option<String>,
    /// Setup offers the base URL to confirm or change, as for a local
    /// server, rather than using it as it is.
    #[serde(default)]
    pub confirm_base_url: bool,
    #[serde(default)]
    pub dialect: Dialect,
}

/// Whether an endpoint needs a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyNeed {
    Required,
    /// A local server may or may not ask for one.
    Optional,
}

/// What the catalog knows about one model on one endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(from = "RawEntry")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent yes-or-no facts about a model, not states"
)]
pub struct CatalogEntry {
    pub model: ModelRef,
    /// How lists show it.
    pub name: String,
    /// In tokens.
    pub context: u32,
    /// In tokens.
    pub max_output: u32,
    /// `None` for an unpriced model.
    pub prices: Option<Prices>,
    pub images: bool,
    pub tools: bool,
    pub reasoning: Reasoning,
    /// Its weights are published.
    pub open_weight: bool,
    /// The one model setup marks for its endpoint.
    pub recommended: bool,
    /// The endpoint caches the model's prompt only when the request asks,
    /// as OpenRouter does for Anthropic's models.
    pub cache_requested: bool,
}

/// Why the catalog cannot be read.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    /// The parser's own message, without the source text it would show,
    /// which may hold a name far too long to.
    #[error("the catalog does not parse, line {line}: {message}")]
    Parse { line: usize, message: String },
    #[error("the catalog lists endpoint `{0}` twice")]
    DuplicatePreset(EndpointId),
    #[error("the catalog lists `{}` on `{}` twice", .0.model, .0.endpoint)]
    DuplicateModel(ModelRef),
    #[error("the catalog lists `{}` on `{}`, an endpoint it does not offer", .0.model, .0.endpoint)]
    UnknownEndpoint(ModelRef),
    #[error("the catalog recommends more than one model on `{0}`")]
    Recommended(EndpointId),
    #[error("the catalog gives `{}` on `{}` a negative price", .0.model, .0.endpoint)]
    NegativePrice(ModelRef),
}

impl Catalog {
    /// The catalog as it ships.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError`] when the embedded seed does not parse or is
    /// inconsistent, which the crate's tests rule out.
    pub fn seed() -> Result<Self, CatalogError> {
        Self::parse(SEED)
    }

    /// The catalog `text` describes, checked for consistency.
    fn parse(text: &str) -> Result<Self, CatalogError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct File {
            presets: Vec<Preset>,
            #[serde(default)]
            models: Vec<CatalogEntry>,
        }
        let File { presets, models } =
            toml::from_str(text).map_err(|error: toml::de::Error| CatalogError::Parse {
                line: error
                    .span()
                    .map_or(1, |span| text[..span.start].matches('\n').count() + 1),
                message: error.message().to_owned(),
            })?;
        let catalog = Self { presets, models };
        catalog.check()?;
        Ok(catalog)
    }

    fn check(&self) -> Result<(), CatalogError> {
        let mut endpoints = BTreeSet::new();
        for preset in &self.presets {
            if !endpoints.insert(&preset.id) {
                return Err(CatalogError::DuplicatePreset(preset.id.clone()));
            }
        }
        let mut models = BTreeSet::new();
        let mut recommended = BTreeSet::new();
        for entry in &self.models {
            if !endpoints.contains(&entry.model.endpoint) {
                return Err(CatalogError::UnknownEndpoint(entry.model.clone()));
            }
            if !models.insert(&entry.model) {
                return Err(CatalogError::DuplicateModel(entry.model.clone()));
            }
            if entry.recommended && !recommended.insert(&entry.model.endpoint) {
                return Err(CatalogError::Recommended(entry.model.endpoint.clone()));
            }
            entry.check()?;
        }
        Ok(())
    }

    /// The endpoints setup offers, in the order it lists them.
    #[must_use]
    pub fn presets(&self) -> &[Preset] {
        &self.presets
    }

    /// The preset named `id`.
    #[must_use]
    pub fn preset(&self, id: &EndpointId) -> Option<&Preset> {
        self.presets.iter().find(|preset| &preset.id == id)
    }

    /// The models listed on `endpoint`, in the catalog's order.
    pub fn shortlist(&self, endpoint: &EndpointId) -> impl Iterator<Item = &CatalogEntry> {
        self.models
            .iter()
            .filter(move |entry| &entry.model.endpoint == endpoint)
    }

    /// The entry for `model`.
    #[must_use]
    pub fn entry(&self, model: &ModelRef) -> Option<&CatalogEntry> {
        self.models.iter().find(|entry| &entry.model == model)
    }

    /// The catalog with the user's `entries`, each replacing any entry with
    /// the same key, since the user's word wins over the shipped data.
    #[must_use]
    pub fn with_entries(mut self, entries: Vec<CatalogEntry>) -> Self {
        for entry in entries {
            match self
                .models
                .iter_mut()
                .find(|held| held.model == entry.model)
            {
                Some(held) => *held = entry,
                None => self.models.push(entry),
            }
        }
        self
    }
}

fn negative(prices: &Prices) -> bool {
    [prices.input, prices.output]
        .into_iter()
        .chain(prices.cache_read)
        .chain(prices.cache_write)
        .any(|price| price < Money::ZERO)
}

impl CatalogEntry {
    /// Checks what one entry can get wrong on its own.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError::NegativePrice`] for a price below zero.
    pub fn check(&self) -> Result<(), CatalogError> {
        if self.prices.is_some_and(|prices| negative(&prices)) {
            return Err(CatalogError::NegativePrice(self.model.clone()));
        }
        Ok(())
    }

    /// What the model can take, as far as the catalog knows; the adapter
    /// adds only what its protocol cannot do.
    #[must_use]
    pub fn capabilities(&self) -> Capabilities {
        // A cache-read price means the endpoint caches, by itself unless
        // the entry says the request must ask.
        let cached = self
            .prices
            .is_some_and(|prices| prices.cache_read.is_some());
        Capabilities {
            tools: self.tools,
            images: self.images,
            reasoning: self.reasoning,
            cache: match (cached, self.cache_requested) {
                (false, _) => Cache::None,
                (true, false) => Cache::Automatic,
                (true, true) => Cache::Requested,
            },
            max_context: self.context,
            max_output: self.max_output,
        }
    }
}

/// An entry as the data spells it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent yes-or-no facts about a model, not states"
)]
struct RawEntry {
    endpoint: EndpointId,
    model: ModelId,
    name: String,
    context: u32,
    max_output: u32,
    prices: Option<RawPrices>,
    images: bool,
    tools: bool,
    reasoning: Reasoning,
    #[serde(default)]
    open_weight: bool,
    #[serde(default)]
    recommended: bool,
    #[serde(default)]
    cache_requested: bool,
}

/// Prices as the data spells them, in dollars per million tokens.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPrices {
    input: Money,
    output: Money,
    cache_read: Option<Money>,
    cache_write: Option<Money>,
}

impl From<RawEntry> for CatalogEntry {
    fn from(raw: RawEntry) -> Self {
        Self {
            model: ModelRef {
                endpoint: raw.endpoint,
                model: raw.model,
            },
            name: raw.name,
            context: raw.context,
            max_output: raw.max_output,
            prices: raw.prices.map(|prices| Prices {
                input: prices.input,
                output: prices.output,
                cache_read: prices.cache_read,
                cache_write: prices.cache_write,
            }),
            images: raw.images,
            tools: raw.tools,
            reasoning: raw.reasoning,
            open_weight: raw.open_weight,
            recommended: raw.recommended,
            cache_requested: raw.cache_requested,
        }
    }
}

#[cfg(test)]
mod tests;
