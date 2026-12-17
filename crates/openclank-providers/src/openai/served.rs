//! The models an OpenAI-compatible server says it serves, at `GET /models`,
//! which setup offers for a local server.

use std::time::Duration;

use serde::Deserialize;

use crate::Proxy;
use crate::http::{Credential, Target};

/// The most bytes of the list read: room for thousands of names.
const MAX_LISTING_BYTES: usize = 1024 * 1024;

/// The longest the whole request may take.
const DEADLINE: Duration = Duration::from_secs(5);

/// The list as the API returns it; every field not read is ignored.
#[derive(Deserialize)]
struct Listing {
    data: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    id: String,
}

/// The names of the models the server at `base_url` lists, asked with
/// `credential` through `proxy`; `None` when it can't be reached, refuses,
/// is slow, or answers with anything but the list.
pub async fn served(
    base_url: &str,
    credential: Option<&Credential>,
    proxy: &Proxy,
) -> Option<Vec<String>> {
    let target = Target::new(base_url, "models").ok()?;
    let client = Target::client(DEADLINE, proxy).ok()?;
    let mut request = client.get(target.url).timeout(DEADLINE);
    if let Some(credential) = credential {
        request = request.bearer_auth(&credential.0);
    }
    let mut response = request.send().await.ok()?.error_for_status().ok()?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > MAX_LISTING_BYTES {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    let listing: Listing = serde_json::from_slice(&body).ok()?;
    Some(listing.data.into_iter().map(|listed| listed.id).collect())
}
