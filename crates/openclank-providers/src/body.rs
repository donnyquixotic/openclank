//! What every adapter's request body shares, whatever its wire format: it is
//! written as JSON, and the configured keys are replaced once it is.

use std::borrow::Cow;

use openclank_core::provider::ProviderError;
use openclank_core::redact::Redactor;
use serde::Serialize;

/// Why a request was not built; nothing was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RequestError {
    /// The request holds something the adapter cannot send.
    #[error("the adapter cannot send {0}")]
    Unsupported(&'static str),
}

impl From<RequestError> for ProviderError {
    fn from(error: RequestError) -> Self {
        match error {
            RequestError::Unsupported(capability) => Self::Unsupported {
                capability: capability.to_owned(),
            },
        }
    }
}

/// `value` as JSON. Every body and argument map serializes; the error names
/// what didn't, should a type that can fail ever be added.
pub(crate) fn json(value: &impl Serialize) -> Result<String, RequestError> {
    serde_json::to_string(value).map_err(|_| RequestError::Unsupported("a value that isn't JSON"))
}

/// `body` as JSON, with every key `redactor` holds replaced.
pub(crate) fn written(body: &impl Serialize, redactor: &Redactor) -> Result<Vec<u8>, RequestError> {
    let text = json(body)?;
    // A key's characters serialize as they are and the marker needs no
    // escape, so the replaced body is still the same JSON.
    Ok(match redactor.redact(&text) {
        Cow::Borrowed(_) => text.into_bytes(),
        Cow::Owned(redacted) => redacted.into_bytes(),
    })
}
