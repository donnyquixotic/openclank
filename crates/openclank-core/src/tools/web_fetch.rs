//! `web_fetch`: the text of a web page. The engine checks the address and
//! bounds the result; a [`Fetcher`] does the network request.

use serde_json::{Value, json};
use url::{Host, Url};

use super::arguments::only;
use super::{Stop, Stopped};
use crate::provider::ToolSpec;
use crate::record::JsonObject;
use crate::redact::Redactor;

/// The most a fetch downloads, in bytes.
pub const MAX_DOWNLOAD_BYTES: usize = 5 * 1024 * 1024;

/// The most text a result returns, in bytes.
const MAX_TEXT_BYTES: usize = 100 * 1024;

/// The most characters a URL holds.
const MAX_URL_CHARS: usize = 2048;

/// Fetches pages for a session, configured when it starts.
pub trait Fetcher: Send + Sync {
    /// Fetches `url`, following redirects within its host and no others.
    ///
    /// # Errors
    ///
    /// Returns [`FetchError::Stopped`] once `stop` fires, and the other
    /// variants when the page could not be fetched or is not text.
    fn fetch(&self, url: &Url, stop: &Stop) -> Result<Fetched, FetchError>;
}

/// What a fetch found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fetched {
    /// The page as text, HTML already rendered.
    Page(Page),
    /// A redirect to another host, which is not followed.
    Redirect(Url),
}

/// A fetched page's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// Where the page was found, after redirects within the host.
    pub url: Url,
    /// Decoded from the charset the server declared, HTML rendered as text.
    pub text: String,
    /// Whether the download stopped at [`MAX_DOWNLOAD_BYTES`].
    pub cut: bool,
}

/// Why a fetch has no page.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// Cancelled or timed out.
    #[error(transparent)]
    Stopped(#[from] Stopped),
    /// The server answered with something other than success.
    #[error("the server answered {0}")]
    Status(String),
    /// The page is not text or HTML.
    #[error("the page is {0}, not text")]
    NotText(String),
    /// No answer came.
    #[error("the page could not be fetched: {0}")]
    Failed(String),
}

/// Why a `web_fetch` call is refused before anything is fetched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    /// The arguments do not match the schema.
    #[error("invalid arguments")]
    Arguments,
    /// Not an absolute `http` or `https` URL.
    #[error("web_fetch takes an absolute http or https URL")]
    NotUrl,
    /// The URL carries a user name or password.
    #[error("web_fetch sends no credentials; remove the user name and password from the URL")]
    Credentials,
    /// `localhost`, a name under it, or a host without a dot.
    #[error("web_fetch refuses localhost and hosts without a dot; use the shell for those")]
    Local,
}

/// A validated `web_fetch`: an `https` URL with a public-looking host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebFetchArgs {
    url: Url,
}

impl WebFetchArgs {
    /// The tool's name.
    pub const NAME: &str = "web_fetch";

    /// Checks the arguments, upgrading `http` to `https`.
    ///
    /// # Errors
    ///
    /// Returns [`Refused`] for arguments that do not match the schema, a URL
    /// that is not absolute `http` or `https`, one that carries credentials,
    /// and a host that is `localhost` or has no dot.
    pub fn validate(args: &JsonObject) -> Result<Self, Refused> {
        only(args, &["url"]).map_err(|_| Refused::Arguments)?;
        let text = args
            .get("url")
            .and_then(Value::as_str)
            .filter(|text| text.chars().count() <= MAX_URL_CHARS)
            .ok_or(Refused::Arguments)?;
        let mut url = Url::parse(text).map_err(|_| Refused::NotUrl)?;
        match url.scheme() {
            "https" => {}
            "http" => url.set_scheme("https").map_err(|()| Refused::NotUrl)?,
            _ => return Err(Refused::NotUrl),
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Refused::Credentials);
        }
        match url.host() {
            Some(Host::Domain(domain)) => {
                let domain = domain.trim_end_matches('.');
                if !domain.contains('.') || domain.ends_with(".localhost") {
                    return Err(Refused::Local);
                }
            }
            Some(Host::Ipv4(_) | Host::Ipv6(_)) => {}
            None => return Err(Refused::NotUrl),
        }
        Ok(Self { url })
    }

    /// The URL to fetch, always `https`.
    #[must_use]
    pub const fn url(&self) -> &Url {
        &self.url
    }

    /// The URL's host, as the documentation list and the prompt name it.
    #[must_use]
    pub fn host(&self) -> &str {
        self.url.host_str().unwrap_or_default()
    }

    /// The tool's definition.
    pub(crate) fn spec() -> ToolSpec {
        ToolSpec {
            name: Self::NAME.to_owned(),
            description: "Fetch a public web page over https and return its text, HTML rendered as text, up to 100 KB; the rest of a longer page is not available. http is upgraded to https. A redirect to another host is not followed: the result names the target, to fetch next if wanted. localhost, hosts without a dot and URLs carrying a user name or password are refused; reach a local server with the shell. Hosts outside the documentation list and the user's saved hosts ask the user first.".to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "maxLength": MAX_URL_CHARS,
                        "description": "An absolute http or https URL.",
                    },
                },
                "required": ["url"],
                "additionalProperties": false,
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        }
    }
}

/// The result the model gets for what a fetch of `asked` found: the page's
/// text, redacted, within 100 KB and with a note when cut, or
/// where the redirect points.
#[must_use]
pub fn result(asked: &Url, fetched: &Fetched, redactor: &Redactor) -> String {
    let page = match fetched {
        Fetched::Redirect(target) => {
            return format!(
                "{asked} redirects to {target}, on another host; fetch that URL to follow it."
            );
        }
        Fetched::Page(page) => page,
    };
    let text = redactor.redact(&page.text);
    let mut end = text.len().min(MAX_TEXT_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let note = if end < text.len() {
        format!(
            "\n\n[Cut at {} KB of {} KB of text; web_fetch can't return the rest.]",
            MAX_TEXT_BYTES / 1024,
            text.len().div_ceil(1024)
        )
    } else if page.cut {
        format!(
            "\n\n[The download stopped at {} MB.]",
            MAX_DOWNLOAD_BYTES / (1024 * 1024)
        )
    } else {
        String::new()
    };
    format!("Fetched {}.\n\n{}{note}", page.url, &text[..end])
}

#[cfg(test)]
mod tests;
