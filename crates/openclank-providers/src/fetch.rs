//! The `web_fetch` adapter: one GET per call, through the proxy if one is
//! set and with no cookies, redirects followed only within the host, the body
//! read up to the download bound and decoded from the charset it declares,
//! and HTML rendered as text.

use std::time::Duration;

use encoding_rs::{Encoding, UTF_8};
use openclank_core::tools::web_fetch::{FetchError, Fetched, Fetcher, MAX_DOWNLOAD_BYTES, Page};
use openclank_core::tools::{Stop, Stopped};
use reqwest::header::{ACCEPT, CONTENT_TYPE, LOCATION};
use reqwest::redirect::{Attempt, Policy};
use reqwest::{Client, ClientBuilder, Response, Url};
use tokio::time::Instant;

use crate::Proxy;
use crate::http::{Raced, install_crypto_provider, race};

/// The most redirects within the host a fetch follows.
const MAX_REDIRECTS: usize = 5;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// What a fetch asks for: Markdown or plain text where a site offers it.
const ACCEPTED: &str = "text/markdown, text/plain;q=0.9, text/html;q=0.8, */*;q=0.1";

/// The width rendered HTML wraps at, in columns.
const RENDER_WIDTH: usize = 100;

/// Fetches pages over HTTP.
pub struct WebFetcher {
    client: Client,
}

/// Why the fetcher could not be built.
#[derive(Debug, thiserror::Error)]
#[error("the web_fetch client could not be built: {0}")]
pub struct ClientError(String);

impl WebFetcher {
    /// A fetcher with its own client, sending through `proxy`.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] when the HTTP client cannot be set up.
    pub fn new(proxy: &Proxy) -> Result<Self, ClientError> {
        Self::with(proxy.apply(Client::builder()))
    }

    fn with(builder: ClientBuilder) -> Result<Self, ClientError> {
        install_crypto_provider();
        let client = builder
            .user_agent(concat!("openclank/", env!("CARGO_PKG_VERSION")))
            .redirect(Policy::custom(within_host))
            .retry(reqwest::retry::never())
            .connect_timeout(CONNECT_TIMEOUT)
            .tls_backend_rustls()
            .build()
            .map_err(|error| ClientError(error.to_string()))?;
        Ok(Self { client })
    }

    /// Fetches `url` under `stop`. The body is rendered on a blocking
    /// task raced under the same stop, so a long render cannot outlast it.
    async fn fetch_under(&self, url: &Url, stop: &Stop) -> Result<Fetched, FetchError> {
        let deadline = Instant::from_std(stop.deadline());
        let (page_url, kind, charset, body, cut) =
            match within(self.download(url), stop, deadline).await?? {
                Downloaded::Redirect(target) => return Ok(Fetched::Redirect(target)),
                Downloaded::Body {
                    url,
                    kind,
                    charset,
                    body,
                    cut,
                } => (url, kind, charset, body, cut),
            };
        let rendering = tokio::task::spawn_blocking(move || render(&kind, charset, &body));
        let text = within(rendering, stop, deadline)
            .await?
            .map_err(|error| FetchError::Failed(error.to_string()))??;
        Ok(Fetched::Page(Page {
            url: page_url,
            text,
            cut,
        }))
    }

    async fn download(&self, url: &Url) -> Result<Downloaded, FetchError> {
        let mut response = self
            .client
            .get(url.clone())
            .header(ACCEPT, ACCEPTED)
            .send()
            .await
            .map_err(failed)?;
        let status = response.status();
        if status.is_redirection() {
            // The policy stopped here: the target is on another host.
            return redirect_target(&response)
                .map(Downloaded::Redirect)
                .ok_or_else(|| FetchError::Status(status.to_string()));
        }
        if !status.is_success() {
            return Err(FetchError::Status(status.to_string()));
        }
        let (kind, charset) = content_type(&response)?;
        let page_url = response.url().clone();
        let mut body = Vec::new();
        let mut cut = false;
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            let room = MAX_DOWNLOAD_BYTES - body.len();
            if chunk.len() > room {
                body.extend_from_slice(&chunk[..room]);
                cut = true;
                break;
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Downloaded::Body {
            url: page_url,
            kind,
            charset,
            body,
            cut,
        })
    }
}

impl Fetcher for WebFetcher {
    fn fetch(&self, url: &Url, stop: &Stop) -> Result<Fetched, FetchError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| FetchError::Failed(error.to_string()))?;
        let fetched = runtime.block_on(self.fetch_under(url, stop));
        // A stopped fetch may leave a blocking task running, a stalled name
        // lookup or a render; dropping the runtime would wait for it.
        runtime.shutdown_background();
        fetched
    }
}

/// What a download found.
enum Downloaded {
    Body {
        url: Url,
        kind: Kind,
        charset: &'static Encoding,
        body: Vec<u8>,
        /// Whether it stopped at [`MAX_DOWNLOAD_BYTES`].
        cut: bool,
    },
    /// A redirect to another host.
    Redirect(Url),
}

/// Waits for `future` until `stop` fires.
async fn within<F: Future>(
    future: F,
    stop: &Stop,
    deadline: Instant,
) -> Result<F::Output, FetchError> {
    let idle = deadline.saturating_duration_since(Instant::now());
    match race(future, stop.cancel(), idle, deadline).await {
        Raced::Done(output) => Ok(output),
        Raced::Cancelled => Err(Stopped::Cancelled.into()),
        Raced::TimedOut => Err(Stopped::TimedOut.into()),
    }
}

/// The body as text, decoded from `charset` unless it starts with a byte
/// order mark: HTML rendered, other text as sent.
fn render(kind: &Kind, charset: &'static Encoding, body: &[u8]) -> Result<String, FetchError> {
    let (text, _, _) = charset.decode(body);
    match kind {
        Kind::Html => html2text::from_read(text.as_bytes(), RENDER_WIDTH)
            .map_err(|error| FetchError::Failed(error.to_string())),
        Kind::Text => Ok(text.into_owned()),
    }
}

/// Follows a redirect that stays on the first request's host, up to
/// [`MAX_REDIRECTS`]; stops at one to another host, so the response names
/// it.
fn within_host(attempt: Attempt<'_>) -> reqwest::redirect::Action {
    let first = attempt.previous().first().and_then(Url::host_str);
    if attempt.previous().len() > MAX_REDIRECTS {
        attempt.error("more than five redirects")
    } else if attempt.url().host_str() == first {
        attempt.follow()
    } else {
        attempt.stop()
    }
}

/// Where a redirect response points, resolved against its URL.
fn redirect_target(response: &Response) -> Option<Url> {
    let location = response.headers().get(LOCATION)?.to_str().ok()?;
    response.url().join(location).ok()
}

/// How a body becomes text.
enum Kind {
    Html,
    Text,
}

/// The kind and the charset the response's content type names: none is
/// taken as text, and a charset missing or unknown as UTF-8.
fn content_type(response: &Response) -> Result<(Kind, &'static Encoding), FetchError> {
    let Some(value) = response.headers().get(CONTENT_TYPE) else {
        return Ok((Kind::Text, UTF_8));
    };
    let value = value.to_str().unwrap_or_default().to_ascii_lowercase();
    let mut parts = value.split(';');
    let essence = parts.next().unwrap_or_default().trim();
    let charset = parts
        .filter_map(|part| part.trim().strip_prefix("charset="))
        .find_map(|label| Encoding::for_label(label.trim_matches('"').as_bytes()))
        .unwrap_or(UTF_8);
    Ok((kind(essence)?, charset))
}

/// The kind a content type's essence names.
fn kind(essence: &str) -> Result<Kind, FetchError> {
    match essence {
        "text/html" | "application/xhtml+xml" => Ok(Kind::Html),
        "application/json" | "application/xml" | "application/javascript" => Ok(Kind::Text),
        _ if essence.starts_with("text/")
            || essence.ends_with("+json")
            || essence.ends_with("+xml") =>
        {
            Ok(Kind::Text)
        }
        _ => Err(FetchError::NotText(essence.to_owned())),
    }
}

fn failed(error: reqwest::Error) -> FetchError {
    // The URL is the model's own; the error's chain says what went wrong.
    let error = error.without_url();
    let mut message = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        message = format!("{message}: {cause}");
        source = cause.source();
    }
    FetchError::Failed(message)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use reqwest::dns::{Name, Resolve, Resolving};
    use tokio_util::sync::CancellationToken;

    use super::*;

    /// A name lookup that blocks a thread far past any test's deadline.
    struct Stalled;

    impl Resolve for Stalled {
        fn resolve(&self, _: Name) -> Resolving {
            Box::pin(async {
                let blocked =
                    tokio::task::spawn_blocking(|| thread::sleep(Duration::from_secs(20)));
                blocked.await.ok();
                Err("stalled".into())
            })
        }
    }

    #[test]
    fn a_stalled_lookup_does_not_hold_a_stopped_fetch() {
        let fetcher =
            WebFetcher::with(Client::builder().no_proxy().dns_resolver(Arc::new(Stalled))).unwrap();
        let began = std::time::Instant::now();
        let stop = Stop::new(CancellationToken::new(), began + Duration::from_millis(200));
        let result = fetcher.fetch(&Url::parse("https://stalled.example/").unwrap(), &stop);
        assert!(
            matches!(result, Err(FetchError::Stopped(Stopped::TimedOut))),
            "{result:?}"
        );
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
    }
}
