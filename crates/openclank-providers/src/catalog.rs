//! The model catalog: the endpoints setup offers, and the models on each
//! with their prices, limits and capabilities, keyed by endpoint and model.
//! Four sources make it, each winning over the ones before: a snapshot of
//! models.dev, the seed's curated shortlist, OpenRouter's own list when it
//! has been refreshed, and the user's entries. Setup and the model picker
//! list the shortlist and the user's entries. The snapshot and the seed are
//! data embedded at build time.

use std::collections::BTreeSet;

use openclank_core::provider::{
    Cache, Capabilities, EndpointId, ModelId, ModelRef, Prices, Protocol, Reasoning,
};
use openclank_core::record::Money;
use serde::Deserialize;

use crate::openai::Dialect;

pub use openrouter::{RefreshError, download};

/// The seed as it ships.
const SEED: &str = include_str!("catalog/seed.toml");

/// The models.dev snapshot as it ships, one entry per line in the seed's
/// fields; `ci/catalog_snapshot.sh` writes it.
const SNAPSHOT: &str = include_str!("catalog/models_dev.jsonl");

/// The endpoints setup offers and the models the catalog describes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    presets: Vec<Preset>,
    models: Vec<CatalogEntry>,
    /// The models setup and the picker list.
    listed: BTreeSet<ModelRef>,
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
    #[error("the models.dev snapshot does not parse, line {line}: {message}")]
    Snapshot { line: usize, message: String },
    /// The parser's own message, which quotes no part of the listing.
    #[error("OpenRouter's list of models does not parse: {0}")]
    Refresh(String),
}

impl Catalog {
    /// The catalog as it ships: the seed over the snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError`] when the embedded seed or snapshot does not
    /// parse, or the seed is inconsistent, which the crate's tests rule out.
    pub fn seed() -> Result<Self, CatalogError> {
        let mut catalog = Self::parse(SEED)?;
        for (index, line) in SNAPSHOT.lines().enumerate() {
            let entry: CatalogEntry =
                serde_json::from_str(line).map_err(|error| CatalogError::Snapshot {
                    line: index + 1,
                    message: error.to_string(),
                })?;
            if !catalog.listed.contains(&entry.model) {
                catalog.models.push(entry);
            }
        }
        Ok(catalog)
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
        let listed = models.iter().map(|entry| entry.model.clone()).collect();
        let catalog = Self {
            presets,
            models,
            listed,
        };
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

    /// The models setup and the picker list on `endpoint`, the seed's
    /// shortlist and the user's entries, in the catalog's order.
    pub fn shortlist(&self, endpoint: &EndpointId) -> impl Iterator<Item = &CatalogEntry> {
        self.models.iter().filter(move |entry| {
            &entry.model.endpoint == endpoint && self.listed.contains(&entry.model)
        })
    }

    /// The entry for `model`.
    #[must_use]
    pub fn entry(&self, model: &ModelRef) -> Option<&CatalogEntry> {
        self.models.iter().find(|entry| &entry.model == model)
    }

    /// The catalog with OpenRouter's `listing`, as its models API returns
    /// it, over what shipped: each model it lists takes the listing's
    /// prices, limits and capabilities, and keeps the name and the facts
    /// only the seed knows. A model the listing describes too poorly to use
    /// is passed over.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError::Refresh`] for a listing that is not the
    /// API's JSON.
    pub fn with_openrouter(mut self, listing: &str) -> Result<Self, CatalogError> {
        for fresh in openrouter::entries(listing)? {
            match self
                .models
                .iter_mut()
                .find(|held| held.model == fresh.model)
            {
                Some(held) => held.refresh(&fresh),
                None => self.models.push(fresh),
            }
        }
        Ok(self)
    }

    /// The catalog with the user's `entries`, each replacing any entry with
    /// the same key, since the user's word wins over the shipped data, and
    /// each listed.
    #[must_use]
    pub fn with_entries(mut self, entries: Vec<CatalogEntry>) -> Self {
        for entry in entries {
            self.listed.insert(entry.model.clone());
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
    /// The context, in tokens, assumed for a model the catalog doesn't
    /// describe: what a small local server commonly serves.
    pub const ASSUMED_CONTEXT: u32 = 32_768;
    /// The output cap assumed for such a model, a quarter of its context, so
    /// its input keeps the rest.
    pub const ASSUMED_MAX_OUTPUT: u32 = Self::ASSUMED_CONTEXT / 4;

    /// What is assumed of `model` when the catalog doesn't describe it:
    /// [`Self::ASSUMED_CONTEXT`] and [`Self::ASSUMED_MAX_OUTPUT`], tools, no
    /// images, no reasoning and no price. A `[[models]]` entry that leaves
    /// fields out gets the same.
    #[must_use]
    pub fn assumed(model: ModelRef) -> Self {
        Self {
            name: model.model.to_string(),
            model,
            context: Self::ASSUMED_CONTEXT,
            max_output: Self::ASSUMED_MAX_OUTPUT,
            prices: None,
            images: false,
            tools: true,
            reasoning: Reasoning::None,
            open_weight: false,
            recommended: false,
            cache_requested: false,
        }
    }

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

    /// This entry with what `fresh` says of the model's prices, limits and
    /// capabilities.
    const fn refresh(&mut self, fresh: &Self) {
        self.context = fresh.context;
        self.max_output = fresh.max_output;
        self.prices = fresh.prices;
        self.images = fresh.images;
        self.tools = fresh.tools;
        self.reasoning = fresh.reasoning;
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

/// An entry as the data spells it; only the endpoint and the model are
/// required, and the rest default to what [`CatalogEntry::assumed`] says.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    endpoint: EndpointId,
    model: ModelId,
    name: Option<String>,
    context: Option<u32>,
    max_output: Option<u32>,
    prices: Option<RawPrices>,
    images: Option<bool>,
    tools: Option<bool>,
    reasoning: Option<Reasoning>,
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
        let assumed = Self::assumed(ModelRef {
            endpoint: raw.endpoint,
            model: raw.model,
        });
        Self {
            name: raw.name.unwrap_or(assumed.name),
            context: raw.context.unwrap_or(assumed.context),
            max_output: raw.max_output.unwrap_or(assumed.max_output),
            prices: raw.prices.map(|prices| Prices {
                input: prices.input,
                output: prices.output,
                cache_read: prices.cache_read,
                cache_write: prices.cache_write,
            }),
            images: raw.images.unwrap_or(assumed.images),
            tools: raw.tools.unwrap_or(assumed.tools),
            reasoning: raw.reasoning.unwrap_or(assumed.reasoning),
            open_weight: raw.open_weight,
            recommended: raw.recommended,
            cache_requested: raw.cache_requested,
            model: assumed.model,
        }
    }
}

mod openrouter;
#[cfg(test)]
mod tests;
