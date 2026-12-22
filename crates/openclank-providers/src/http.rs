//! What every HTTP adapter shares, whatever its wire protocol: the
//! endpoint's credential, where its requests go and the client that sends
//! them, the limit every wait runs under, and the failure a non-success
//! status stands for, with a redacted excerpt of its body. `doctor`'s
//! request, without a key, to see that anything answers is made here too.

use std::fmt;
use std::future::poll_fn;
use std::iter;
use std::pin::pin;
use std::sync::Once;
use std::task::Poll;
use std::time::{Duration, SystemTime};

use openclank_core::provider::{Protocol, ProviderError, UsageSeen};
use openclank_core::redact::Redactor;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{Client, Response, Url};
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;
use url::Host;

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

/// Waits for `future` until `cancel` fires or `until` passes.
pub(crate) async fn race<F: Future>(
    future: F,
    cancel: &CancellationToken,
    until: Instant,
) -> Raced<F::Output> {
    let mut future = pin!(future);
    let mut cancelled = pin!(cancel.cancelled());
    let mut limit = pin!(sleep_until(until));
    // The limit is checked before the operation, so one that is ready at
    // once cannot carry a response past its limit.
    poll_fn(|cx| {
        if cancelled.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Raced::Cancelled);
        }
        if Instant::now() >= until || limit.as_mut().poll(cx).is_ready() {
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
    let cause = if nothing_listening(error) {
        "nothing is listening there; start the server, or pick another model".to_owned()
    } else {
        connect_cause(error)
    };
    ProviderError::Unreachable {
        address: address(error),
        cause,
    }
}

/// Whether `error` is a connection to this computer's loopback that was
/// refused, so no server runs at that port.
fn nothing_listening(error: &reqwest::Error) -> bool {
    let refused = iter::successors(std::error::Error::source(error), |cause| cause.source())
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .any(|io| io.kind() == std::io::ErrorKind::ConnectionRefused);
    refused && error.url().is_some_and(loopback)
}

/// Whether `url` names this computer: `localhost` or a loopback address.
fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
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

/// Why nothing answered at an endpoint, at the `host:port` each names,
/// without the path, which may carry a secret.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Unreached {
    /// A connection to this computer's loopback was refused.
    #[error("nothing is listening at {0}; start the server there")]
    NothingListening(String),
    /// No answer came within the deadline.
    #[error("no answer from {0} in {secs} s", secs = .1.as_secs())]
    NoAnswer(String, Duration),
    /// Refused by another host, or its name not resolved: the address and
    /// why.
    #[error("couldn't connect to {0}: {1}")]
    Unreachable(String, String),
    /// The connection opened, then broke off before an answer: the address
    /// and why.
    #[error("no answer from {0}: {1}")]
    BrokenOff(String, String),
    /// The base URL can't be sent to, or no HTTP client could be built.
    #[error("{0}")]
    Unusable(String),
}

/// Asks the endpoint at `base_url`, which speaks `protocol`, for its list
/// of models through `proxy` within `deadline`. Any answer, a refusal for
/// want of a key included, means it can be reached; since no key is sent,
/// an answer says nothing about one.
///
/// # Errors
///
/// Returns [`Unreached`] when no answer came, saying why.
pub async fn reach(
    protocol: Protocol,
    base_url: &str,
    proxy: &Proxy,
    deadline: Duration,
) -> Result<(), Unreached> {
    let path = match protocol {
        Protocol::OpenAiCompatible | Protocol::OpenAiResponses => "models",
        Protocol::AnthropicMessages => "v1/models",
    };
    let unusable = |error: &dyn std::error::Error| Unreached::Unusable(error.to_string());
    let target = Target::new(base_url, path).map_err(|error| unusable(&error))?;
    let client = Target::client(deadline, proxy).map_err(|error| unusable(&error))?;
    let mut url = target.url;
    // A key in the URL's user information would go as basic authorization.
    url.set_username("")
        .and_then(|()| url.set_password(None))
        .map_err(|()| Unreached::Unusable("the base URL has no host".to_owned()))?;
    match client.get(url).timeout(deadline).send().await {
        Ok(_) => Ok(()),
        Err(error) if error.is_timeout() => Err(Unreached::NoAnswer(address(&error), deadline)),
        Err(error) if nothing_listening(&error) => {
            Err(Unreached::NothingListening(address(&error)))
        }
        Err(error) if !error.is_connect() => {
            Err(Unreached::BrokenOff(address(&error), connect_cause(&error)))
        }
        Err(error) => Err(Unreached::Unreachable(
            address(&error),
            connect_cause(&error),
        )),
    }
}

pub(crate) const fn cancelled(usage: UsageSeen) -> ProviderError {
    ProviderError::Cancelled { usage }
}

/// The failure the non-success status of `response` stands for, with a
/// bounded excerpt of its body, each read of which may wait `idle`;
/// redirects are among the statuses, never followed.
pub(crate) async fn status_failure(
    mut response: Response,
    redactor: &Redactor,
    cancel: &CancellationToken,
    idle: Duration,
) -> ProviderError {
    let code = response.status().as_u16();
    let retry_after = retry_after(response.headers(), SystemTime::now());
    let mut body = Vec::new();
    let whole = loop {
        match race(response.chunk(), cancel, Instant::now() + idle).await {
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

/// How long `headers` ask to wait before a retry, `now` being the time a
/// date is measured from: the first of `retry-after-ms` and `Retry-After`,
/// in seconds or as a date, that gives a wait at all. `Duration::MAX`, past
/// any cap, is for `x-should-retry: false` and a number too large to hold.
fn retry_after(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let text = |name| headers.get(name)?.to_str().ok().map(str::trim);
    if text("x-should-retry") == Some("false") {
        return Some(Duration::MAX);
    }
    let wait = |number: &str, per_second: f64| {
        let seconds = number.parse::<f64>().ok()? / per_second;
        (seconds > 0.0).then(|| Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX))
    };
    let after = text(RETRY_AFTER.as_str());
    text("retry-after-ms")
        .and_then(|value| wait(value, 1000.0))
        .or_else(|| wait(after?, 1.0))
        .or_else(|| {
            let date = httpdate::parse_http_date(after?).ok()?;
            date.duration_since(now).ok()
        })
        .filter(|wait| !wait.is_zero())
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
