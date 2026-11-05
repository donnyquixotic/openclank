//! What every HTTP adapter shares, whatever its wire protocol: the
//! endpoint's credential, where its requests go and the client that reaches
//! only that place, the deadline every wait runs under, the admission of
//! what the host resolves to, and the failure a non-success status stands
//! for, with an excerpt of its body cut only from text checked whole.

use std::fmt;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::Once;
use std::task::Poll;
use std::time::Duration;

use oclank_core::provider::{ProviderError, RefusedReason, UsageSeen};
use oclank_core::redact::{Redactor, WITHHELD, presentation_withheld};
use reqwest::header::RETRY_AFTER;
use reqwest::{Client, Response, Url};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::destination::{self, Destination, Reach, Refusal};

/// The most of an error response's body kept as its excerpt, in bytes.
const MAX_EXCERPT_BYTES: usize = 4 * 1024;

/// The most of an error response's body read to check it whole before an
/// excerpt is cut from it: room for the longest known value with every
/// character spelled as a six-byte JSON escape, and to spare.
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
    /// The scheme is neither `https` nor, for a local endpoint, `http`.
    #[error("the endpoint's scheme `{0}` is not https, or http for a local server")]
    Scheme(String),
}

/// Where an endpoint's requests go, and what it may reach.
pub(crate) struct Target {
    pub(crate) url: Url,
    host: String,
    port: u16,
    reach: Reach,
}

impl Target {
    /// Requests to `path` under `base_url`, over `https`, or plaintext `http`
    /// when `allow_local` admits a local server.
    pub(crate) fn new(
        base_url: &str,
        path: &str,
        allow_local: bool,
    ) -> Result<Self, EndpointError> {
        let joined = format!("{}/{path}", base_url.trim_end_matches('/'));
        let url = Url::parse(&joined).map_err(|error| EndpointError::Url(error.to_string()))?;
        let reach = match url.scheme() {
            "https" if allow_local => Reach::Local,
            "https" => Reach::Public,
            "http" if allow_local => Reach::LocalPlaintext,
            other => return Err(EndpointError::Scheme(other.to_owned())),
        };
        let host = url
            .host_str()
            .ok_or_else(|| EndpointError::Url("it has no host".to_owned()))?
            .to_owned();
        let port = url
            .port_or_known_default()
            .ok_or_else(|| EndpointError::Url("it has no port".to_owned()))?;
        Ok(Self {
            url,
            host,
            port,
            reach,
        })
    }

    /// Resolves the host once and admits what it resolves to.
    pub(crate) async fn admit(
        &self,
        cancel: &CancellationToken,
        idle: Duration,
        deadline: Instant,
    ) -> Result<Destination, Failed> {
        let resolved = destination::resolve(&self.host, self.port, self.reach);
        match race(resolved, cancel, idle, deadline).await {
            Raced::Done(Ok(destination)) => Ok(destination),
            Raced::Done(Err(Refusal::Unresolved { .. })) | Raced::TimedOut => {
                Err(Box::new(refused(RefusedReason::Resolution)))
            }
            Raced::Done(Err(Refusal::NotGlobal { .. } | Refusal::Plaintext { .. })) => {
                Err(Box::new(refused(RefusedReason::Destination)))
            }
            Raced::Cancelled => Err(Box::new(cancelled(UsageSeen::default()))),
        }
    }

    /// A client that reaches only `destination`: pinned addresses, no proxy,
    /// no redirects, no transport retries and no pooled connections.
    pub(crate) fn client(
        &self,
        destination: &Destination,
        connect_timeout: Duration,
    ) -> Result<Client, Failed> {
        install_crypto_provider();
        Client::builder()
            .user_agent(concat!("oclank/", env!("CARGO_PKG_VERSION")))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            // A resend the transport makes on its own is a second request
            // the endpoint may bill; every attempt is the engine's.
            .retry(reqwest::retry::never())
            .https_only(self.reach.https())
            .connect_timeout(connect_timeout)
            .pool_max_idle_per_host(0)
            .tls_backend_rustls()
            .resolve_to_addrs(destination.host(), destination.addresses())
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
fn install_crypto_provider() {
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

pub(crate) const fn refused(reason: RefusedReason) -> ProviderError {
    ProviderError::Refused { reason }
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

/// The excerpt of an error body read whole: its first
/// [`MAX_EXCERPT_BYTES`], or [`WITHHELD`] when a body longer than that is
/// one the engine's presentation screen would withhold; and [`NOT_READ_WHOLE`]
/// for a body that broke off, went silent or ran past
/// [`MAX_ERROR_BODY_BYTES`] (`None`). A cut is made only in text checked
/// whole, since a cut through a known value, or a body that stops inside
/// one, leaves a part of it that no redaction recognizes.
fn excerpt(redactor: &Redactor, body: Option<&[u8]>) -> String {
    let Some(body) = body else {
        return NOT_READ_WHOLE.to_owned();
    };
    if body.len() > MAX_EXCERPT_BYTES
        && presentation_withheld(redactor, &String::from_utf8_lossy(body))
    {
        return WITHHELD.to_owned();
    }
    String::from_utf8_lossy(&body[..body.len().min(MAX_EXCERPT_BYTES)]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_reaches_as_far_as_its_scheme_and_allow_local_say() {
        let reach = |url: &str, allow_local| Target::new(url, "p", allow_local).map(|t| t.reach);
        assert_eq!(reach("https://api.example/v1", false), Ok(Reach::Public));
        assert_eq!(reach("https://gpu.lan/v1", true), Ok(Reach::Local));
        assert_eq!(
            reach("http://127.0.0.1:8080/v1", true),
            Ok(Reach::LocalPlaintext)
        );
        assert_eq!(
            reach("http://127.0.0.1:8080/v1", false),
            Err(EndpointError::Scheme("http".to_owned()))
        );
        let target = Target::new("https://api.example/v1/", "chat/completions", false).unwrap();
        assert_eq!(
            target.url.as_str(),
            "https://api.example/v1/chat/completions"
        );
        assert_eq!((target.host.as_str(), target.port), ("api.example", 443));
    }
}
