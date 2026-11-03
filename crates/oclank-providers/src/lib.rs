//! Model providers for OpenClank.
//!
//! Adapters translate the engine's provider contract into each wire protocol,
//! OpenAI-compatible and Anthropic, and the catalog describes the models an
//! endpoint offers, with pricing and limits, keyed by endpoint and model.

#[expect(missing_docs, reason = "plain data: names carry the meaning")]
pub mod catalog;
pub mod destination;
mod echo;
pub mod http;
pub mod openai;
pub mod sse;

pub use echo::Echo;
