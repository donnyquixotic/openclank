//! What every HTTP adapter shares, whatever its wire protocol: the
//! endpoint's credential, where its requests go and the client that sends
//! them, the deadline every wait runs under, and the failure a non-success
//! status stands for, with a redacted excerpt of its body.

use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::Once;
use std::task::Poll;
use std::time::Duration;

use openclank_core::provider::{ProviderError, UsageSeen};
use openclank_core::redact::Redactor;
use reqwest::header::RETRY_AFTER;
use reqwest::{Client, Response, Url};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::Proxy;

/// The most of an error response's body kept as its excerpt, in bytes.
const MAX_EXCERPT_BYTES: usize = 4 * 1024;

/// The most of an error response's body read before an excerpt is cut from
/// it: room for the excerpt and the longest key, and to spare.
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

/// The excerpt of an error body that was not read to its end.
const NOT_READ_WHOLE: &str = "[excerpt withheld: the body was not read whole]";

/// A key for one endpoint, never shown.
#[derive(Clone)]
pub struct Credential(pub(crate) String);

impl Credential {
    /// The key `value`, which the caller has also registered with the
    /// redactor.
    #[must_use]
    pub const fn new(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credential([withheld])")
    }
}

/// Why an endpoint cannot be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EndpointError {
    /// The base URL does not parse, or has no host.
    #[error("the endpoint's base URL is not a usable URL: {0}")]
    Url(String),
    /// The scheme is neither `https` nor `http`.
    #[error("the endpoint's scheme `{0}` is not https or http")]
    Scheme(String),
}

/// Where an endpoint's requests go.
pub(crate) struct Target {
    pub(crate) url: Url,
}

impl Target {
    /// Requests to `path` under `base_url`, over `https` or `http`.
    pub(crate) fn new(base_url: &str, path: &str) -> Result<Self, EndpointError> {
        let joined = format!("{}/{path}", base_url.trim_end_matches('/'));
        let url = Url::parse(&joined).map_err(|error| EndpointError::Url(error.to_string()))?;
        match url.scheme() {
            "https" | "http" => {}
            other => return Err(EndpointError::Scheme(other.to_owned())),
        }
        if url.host_str().is_none() {
            return Err(EndpointError::Url("it has no host".to_owned()));
        }
        Ok(Self { url })
    }

    /// The client requests to the target go through: through `proxy` when
    /// it names one, following no redirect, so the key goes to no host but
    /// the endpoint and that proxy, and neither retrying nor pooling.
    pub(crate) fn client(connect_timeout: Duration, proxy: &Proxy) -> Result<Client, Failed> {
        install_crypto_provider();
        proxy
            .apply(Client::builder())
            .user_agent(concat!("openclank/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            // A resend the transport makes on its own is a second request
            // the endpoint may bill; every attempt is the engine's.
            .retry(reqwest::retry::never())
            .connect_timeout(connect_timeout)
            .pool_max_idle_per_host(0)
            .tls_backend_rustls()
            .build()
            .map_err(|_| {
                Box::new(ProviderError::Unsupported {
                    capability: "an HTTP client for this endpoint".to_owned(),
                })
            })
    }
}

static CRYPTO_PROVIDER: Once = Once::new();

/// Makes `ring` the process's TLS provider, once; one another part of the
/// process installed first stays, which is as safe.
pub(crate) fn install_crypto_provider() {
    CRYPTO_PROVIDER.call_once(|| {
        drop(rustls::crypto::ring::default_provider().install_default());
    });
}

/// How a raced wait ended.
pub(crate) enum Raced<T> {
    Done(T),
    Cancelled,
    TimedOut,
}

/// Waits for `future` until `cancel` fires or `idle` passes, and never past
/// `deadline`.
pub(crate) async fn race<F: Future>(
    future: F,
    cancel: &CancellationToken,
    idle: Duration,
    deadline: Instant,
) -> Raced<F::Output> {
    let mut future = pin!(future);
    let mut cancelled = pin!(cancel.cancelled());
    let expires_at = deadline.min(Instant::now() + idle);
    let mut limit = pin!(sleep_until(expires_at));
    // The limit is checked before the operation, so one that is ready at
    // once cannot carry a response past its deadline.
    poll_fn(|cx| {
        if cancelled.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Raced::Cancelled);
        }
        if Instant::now() >= expires_at || limit.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Raced::TimedOut);
        }
        future.as_mut().poll(cx).map(Raced::Done)
    })
    .await
}

/// A failure, boxed while it travels: the error type is large.
pub(crate) type Failed = Box<ProviderError>;

/// A transport failure after the request may have been sent.
pub(crate) fn transport(reason: &str, usage: UsageSeen) -> ProviderError {
    ProviderError::Transport {
        reason: reason.to_owned(),
        usage,
    }
}

/// The failure of a connection to `error`'s address that never opened.
pub(crate) fn unreachable(error: &reqwest::Error) -> ProviderError {
    ProviderError::Unreachable {
        address: address(error),
        cause: connect_cause(error),
    }
}

/// `host:port` of the address `error` was for; the path is left out, since
/// it may carry a secret.
pub(crate) fn address(error: &reqwest::Error) -> String {
    error.url().map_or_else(
        || "the endpoint".to_owned(),
        |url| match (url.host_str(), url.port_or_known_default()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            (None, _) => "the endpoint".to_owned(),
        },
    )
}

/// Why a connection never opened, in words: the operating system's own
/// for what it reported, or the innermost cause's.
pub(crate) fn connect_cause(error: &reqwest::Error) -> String {
    let mut innermost: &dyn std::error::Error = error;
    let mut cause = std::error::Error::source(error);
    while let Some(next) = cause {
        if let Some(io) = next.downcast_ref::<std::io::Error>() {
            return match io.kind() {
                std::io::ErrorKind::ConnectionRefused => "connection refused".to_owned(),
                std::io::ErrorKind::TimedOut => "it timed out".to_owned(),
                _ => io.to_string(),
            };
        }
        innermost = next;
        cause = next.source();
    }
    innermost.to_string()
}

pub(crate) const fn cancelled(usage: UsageSeen) -> ProviderError {
    ProviderError::Cancelled { usage }
}

/// The failure the non-success status of `response` stands for, with a
/// bounded excerpt of its body, read under the same limits as the request;
/// redirects are among them, never followed.
pub(crate) async fn status_failure(
    mut response: Response,
    redactor: &Redactor,
    cancel: &CancellationToken,
    idle: Duration,
    deadline: Instant,
) -> ProviderError {
    let code = response.status().as_u16();
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let mut body = Vec::new();
    let whole = loop {
        match race(response.chunk(), cancel, idle, deadline).await {
            Raced::Done(Ok(Some(bytes))) if body.len() + bytes.len() <= MAX_ERROR_BODY_BYTES => {
                body.extend_from_slice(&bytes);
            }
            Raced::Done(Ok(None)) => break true,
            Raced::Cancelled => return cancelled(UsageSeen::default()),
            // The status stands; a body that ran long, broke off or went
            // silent gives no excerpt.
            Raced::Done(Ok(Some(_)) | Err(_)) | Raced::TimedOut => break false,
        }
    };
    ProviderError::Status {
        code,
        retry_after,
        body_excerpt: excerpt(redactor, whole.then_some(body.as_slice())),
        usage: UsageSeen::default(),
    }
}

/// The excerpt of an error body read whole: redacted, then cut to its first
/// [`MAX_EXCERPT_BYTES`]; and [`NOT_READ_WHOLE`] for a body that broke off,
/// went silent or ran past [`MAX_ERROR_BODY_BYTES`] (`None`), which could
/// end inside a key. Redacting first matters, since a cut through a key
/// leaves a part of it that redaction no longer recognizes.
pub(crate) fn excerpt(redactor: &Redactor, body: Option<&[u8]>) -> String {
    let Some(body) = body else {
        return NOT_READ_WHOLE.to_owned();
    };
    let text = String::from_utf8_lossy(body);
    let redacted = redactor.redact(&text);
    redacted[..redacted.floor_char_boundary(MAX_EXCERPT_BYTES)].to_owned()
}

#[cfg(test)]
mod tests;
