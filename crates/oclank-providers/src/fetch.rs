//! The `web_fetch` adapter: one GET per call, straight to the host with no
//! proxy and no cookies, redirects followed only within the host, the body
//! read up to the download bound, and HTML rendered as text.

use std::time::Duration;

use oclank_core::tools::web_fetch::{FetchError, Fetched, Fetcher, MAX_DOWNLOAD_BYTES, Page};
use oclank_core::tools::{Stop, Stopped};
use reqwest::header::{ACCEPT, CONTENT_TYPE, LOCATION};
use reqwest::redirect::{Attempt, Policy};
use reqwest::{Client, Response, Url};
use tokio::time::Instant;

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
    /// A fetcher with its own client.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError`] when the HTTP client cannot be set up.
    pub fn new() -> Result<Self, ClientError> {
        install_crypto_provider();
        let client = Client::builder()
            .user_agent(concat!("oclank/", env!("CARGO_PKG_VERSION")))
            .no_proxy()
            .redirect(Policy::custom(within_host))
            .retry(reqwest::retry::never())
            .connect_timeout(CONNECT_TIMEOUT)
            .tls_backend_rustls()
            .build()
            .map_err(|error| ClientError(error.to_string()))?;
        Ok(Self { client })
    }

    async fn get(&self, url: &Url) -> Result<Fetched, FetchError> {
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
                .map(Fetched::Redirect)
                .ok_or_else(|| FetchError::Status(status.to_string()));
        }
        if !status.is_success() {
            return Err(FetchError::Status(status.to_string()));
        }
        let kind = kind(&response)?;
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
        let text = match kind {
            Kind::Html => html2text::from_read(body.as_slice(), RENDER_WIDTH)
                .map_err(|error| FetchError::Failed(error.to_string()))?,
            Kind::Text => String::from_utf8_lossy(&body).into_owned(),
        };
        Ok(Fetched::Page(Page {
            url: page_url,
            text,
            cut,
        }))
    }
}

impl Fetcher for WebFetcher {
    fn fetch(&self, url: &Url, stop: &Stop) -> Result<Fetched, FetchError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| FetchError::Failed(error.to_string()))?;
        runtime.block_on(async {
            let deadline = Instant::from_std(stop.deadline());
            let idle = deadline.saturating_duration_since(Instant::now());
            match race(self.get(url), stop.cancel(), idle, deadline).await {
                Raced::Done(fetched) => fetched,
                Raced::Cancelled => Err(Stopped::Cancelled.into()),
                Raced::TimedOut => Err(Stopped::TimedOut.into()),
            }
        })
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

/// The kind the response's content type names; none is taken as text.
fn kind(response: &Response) -> Result<Kind, FetchError> {
    let Some(value) = response.headers().get(CONTENT_TYPE) else {
        return Ok(Kind::Text);
    };
    let value = value.to_str().unwrap_or_default().to_ascii_lowercase();
    let essence = value.split(';').next().unwrap_or_default().trim();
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
