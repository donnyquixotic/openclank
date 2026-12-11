//! The HTTP side of an MCP server reached at an address, as the
//! streamable-HTTP transport has it. Each message is its own POST. Its
//! answer comes as JSON, or as an event stream that ends with it, and a
//! notification gets no answer. No redirect is followed, so the headers
//! reach that server and the proxy alone.

use std::time::Duration;

use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Response, StatusCode, Url};
use serde_json::Value;

use crate::Proxy;
use crate::http::install_crypto_provider;
use crate::sse::{Frame, Framer};

/// How long connecting to the server may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The header a server on an earlier protocol names its session in.
const SESSION: &str = "mcp-session-id";

/// Posts an MCP server's messages to its address.
pub struct McpHttp {
    client: Client,
    url: Url,
    /// Sent with every message.
    headers: HeaderMap,
}

/// Why a message got no answer.
#[derive(Debug, thiserror::Error)]
pub enum McpHttpError {
    /// The server refused the token, or asked for one.
    #[error(
        "the server refused the token (HTTP 401); a server that only takes a sign-in in the browser can be reached through `npx -y mcp-remote <url>`"
    )]
    Unauthorized,
    /// The server answered with a redirect, which is not followed.
    #[error("the server redirected the request to another address, which isn't followed")]
    Redirected,
    /// Another failure status.
    #[error("the server answered HTTP {0}")]
    Status(u16),
    /// The connection to the server's address never opened.
    #[error("couldn't connect to {address}: {cause}")]
    Unreachable {
        /// `host:port`, without the path, which may carry a secret.
        address: String,
        /// In words, such as "connection refused".
        cause: String,
    },
    /// The request could not be sent, or its answer not read.
    #[error("{0}")]
    Transport(String),
    /// The answer arrived but doesn't read as one.
    #[error("the server's answer isn't a JSON-RPC message: {0}")]
    Invalid(String),
    /// A configured header's name or value can't be sent.
    #[error("the header `{0}` can't be sent")]
    Header(String),
}

/// A message's answer, and the session a server on an earlier protocol
/// named.
pub struct Reply {
    /// `None` for a notification.
    pub message: Option<Value>,
    /// From the `Mcp-Session-Id` header, which later messages carry.
    pub session: Option<String>,
}

impl McpHttp {
    /// A client for the server at `url`, through `proxy`, sending
    /// `headers` with every message; their values are marked sensitive.
    ///
    /// # Errors
    ///
    /// Returns [`McpHttpError`] when a header can't be sent or the HTTP
    /// client cannot be set up.
    pub fn new(
        url: Url,
        headers: &[(String, String)],
        proxy: &Proxy,
    ) -> Result<Self, McpHttpError> {
        install_crypto_provider();
        let client = proxy
            .apply(Client::builder())
            .user_agent(concat!("openclank/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(CONNECT_TIMEOUT)
            .tls_backend_rustls()
            .build()
            .map_err(|error| McpHttpError::Transport(error.to_string()))?;
        let headers = headers
            .iter()
            .map(|(name, value)| {
                let header = || McpHttpError::Header(name.clone());
                let mut value = HeaderValue::from_str(value).map_err(|_| header())?;
                value.set_sensitive(true);
                Ok((
                    HeaderName::from_bytes(name.as_bytes()).map_err(|_| header())?,
                    value,
                ))
            })
            .collect::<Result<_, McpHttpError>>()?;
        Ok(Self {
            client,
            url,
            headers,
        })
    }

    /// Posts `message` with `extra` headers, and reads the answer to its
    /// `id` from the reply; a message without an `id` is a notification.
    ///
    /// # Errors
    ///
    /// Returns [`McpHttpError`] when the server refuses or redirects the
    /// request, answers with another failure, or its answer can't be read.
    pub async fn post(
        &self,
        message: &Value,
        extra: &[(&str, &str)],
    ) -> Result<Reply, McpHttpError> {
        let mut request = self
            .client
            .post(self.url.clone())
            .headers(self.headers.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(message.to_string());
        for (name, value) in extra {
            request = request.header(*name, *value);
        }
        let response = request.send().await.map_err(transport)?;
        match response.status() {
            StatusCode::UNAUTHORIZED => return Err(McpHttpError::Unauthorized),
            status if status.is_redirection() => return Err(McpHttpError::Redirected),
            status if !status.is_success() => return Err(McpHttpError::Status(status.as_u16())),
            _ => {}
        }
        let session = response
            .headers()
            .get(SESSION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let Some(id) = message.get("id") else {
            return Ok(Reply {
                message: None,
                session,
            });
        };
        let streamed = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|kind| kind.starts_with("text/event-stream"));
        let message = if streamed {
            answer_in_stream(response, id).await?
        } else {
            let body = response.bytes().await.map_err(transport)?;
            serde_json::from_slice(&body)
                .map_err(|error| McpHttpError::Invalid(error.to_string()))?
        };
        Ok(Reply {
            message: Some(message),
            session,
        })
    }
}

/// Reads `response`'s events until one answers `id`; the server's own
/// requests and notifications on the way are passed over.
async fn answer_in_stream(mut response: Response, id: &Value) -> Result<Value, McpHttpError> {
    let mut cutter = Framer::new();
    let mut frames = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport)? {
        cutter
            .push(&chunk, &mut frames)
            .map_err(|reason| McpHttpError::Invalid(format!("{reason:?}")))?;
        for frame in frames.drain(..) {
            if let Frame::Data(data) = frame
                && let Ok(message) = serde_json::from_str::<Value>(&data)
                && message.get("id") == Some(id)
                && (message.get("result").is_some() || message.get("error").is_some())
            {
                return Ok(message);
            }
        }
    }
    Err(McpHttpError::Invalid(
        "the event stream ended without an answer".to_owned(),
    ))
}

fn transport(error: reqwest::Error) -> McpHttpError {
    if error.is_connect() {
        return McpHttpError::Unreachable {
            address: crate::http::address(&error),
            cause: crate::http::connect_cause(&error),
        };
    }
    McpHttpError::Transport(error.without_url().to_string())
}

#[cfg(test)]
mod tests;
