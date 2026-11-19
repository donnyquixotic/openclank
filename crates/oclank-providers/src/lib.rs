//! Model providers for OpenClank.
//!
//! Adapters translate the engine's provider contract into a wire protocol,
//! OpenAI-compatible for now, besides the built-in echo, and the catalog
//! describes the models an endpoint offers, with pricing and limits, keyed
//! by endpoint and model. The `web_fetch` adapter shares their HTTP client
//! setup and their proxy.

#[expect(missing_docs, reason = "plain data: names carry the meaning")]
pub mod catalog;
mod echo;
mod fetch;
pub mod http;
pub mod openai;
mod proxy;
pub mod sse;

pub use echo::Echo;
pub use fetch::{ClientError, WebFetcher};
pub use proxy::{Proxy, ProxyError};
