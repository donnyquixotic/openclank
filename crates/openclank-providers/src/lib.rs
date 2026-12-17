//! Model providers for OpenClank.
//!
//! Adapters translate the engine's provider contract into a wire protocol,
//! OpenAI-compatible chat completions, OpenAI's Responses API or Anthropic
//! Messages, besides the
//! built-in echo, and the catalog describes the models an endpoint offers,
//! with pricing and limits, keyed by endpoint and model. The adapters share
//! one request walk and body writer, and `web_fetch` and the client for MCP
//! servers reached at an address share their HTTP setup and their proxy.

pub mod anthropic;
pub mod body;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
pub mod catalog;
mod echo;
mod exchange;
mod fetch;
pub mod http;
pub mod mcp_http;
pub mod openai;
mod proxy;
pub mod responses;
pub mod sse;

pub use echo::Echo;
pub use fetch::{ClientError, WebFetcher};
pub use proxy::{Proxy, ProxyError};
