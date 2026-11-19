//! What every adapter's request body shares, whatever its wire format: the
//! bound it is written within, so a body past its cap is refused before it
//! exists in full, and the configured keys replaced once it is written.

use std::borrow::Cow;
use std::io;

use oclank_core::provider::{ProviderError, RefusedReason};
use oclank_core::record::JsonObject;
use oclank_core::redact::Redactor;
use serde::Serialize;

/// The most bytes a request body may take: room for several images, and
/// within what Anthropic's Messages API takes.
pub const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;

/// Why a request was not built; nothing was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RequestError {
    /// The body passes its bound or carries a credential.
    #[error("the request was refused before it was sent: {0:?}")]
    Refused(RefusedReason),
    /// The request holds something the adapter cannot send.
    #[error("the adapter cannot send {0}")]
    Unsupported(&'static str),
}

impl From<RequestError> for ProviderError {
    fn from(error: RequestError) -> Self {
        match error {
            RequestError::Refused(reason) => Self::Refused { reason },
            RequestError::Unsupported(capability) => Self::Unsupported {
                capability: capability.to_owned(),
            },
        }
    }
}

/// A body past the bound, or one the bound cut short.
pub(crate) const TOO_LARGE: RequestError = RequestError::Refused(RefusedReason::RequestTooLarge);

/// `body` as JSON within [`MAX_REQUEST_BYTES`], with every key `redactor`
/// holds replaced.
pub(crate) fn written(body: &impl Serialize, redactor: &Redactor) -> Result<Vec<u8>, RequestError> {
    let mut writer = Bounded::new(MAX_REQUEST_BYTES);
    // Borrowed strings and maps serialize without fail; the writer's bound is
    // the one failure left.
    serde_json::to_writer(&mut writer, body).map_err(|_| TOO_LARGE)?;
    let text = String::from_utf8(writer.bytes).map_err(|_| TOO_LARGE)?;
    // A key's characters serialize as they are and the marker needs no
    // escape, so the replaced body is still the same JSON.
    let redacted = match redactor.redact(&text) {
        Cow::Borrowed(_) => text,
        Cow::Owned(redacted) => redacted,
    };
    if redacted.len() > MAX_REQUEST_BYTES {
        return Err(TOO_LARGE);
    }
    Ok(redacted.into_bytes())
}

/// What the strings a body is built from may still allocate, so preparing a
/// request cannot take much more memory than the body itself may.
pub(crate) struct Budget {
    left: usize,
}

impl Budget {
    pub(crate) const fn new() -> Self {
        Self {
            left: MAX_REQUEST_BYTES,
        }
    }

    pub(crate) fn take(&mut self, bytes: usize) -> Result<(), RequestError> {
        self.left = self.left.checked_sub(bytes).ok_or(TOO_LARGE)?;
        Ok(())
    }

    /// A call's arguments as a JSON string, written within what is left.
    pub(crate) fn arguments(&mut self, args: &JsonObject) -> Result<String, RequestError> {
        let mut writer = Bounded::new(self.left);
        // Only the bound can fail a map with string keys.
        serde_json::to_writer(&mut writer, args).map_err(|_| TOO_LARGE)?;
        self.take(writer.bytes.len())?;
        String::from_utf8(writer.bytes).map_err(|_| TOO_LARGE)
    }
}

/// A writer that refuses to grow past its limit.
struct Bounded {
    bytes: Vec<u8>,
    limit: usize,
}

impl Bounded {
    const fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }
}

impl io::Write for Bounded {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + buf.len() > self.limit {
            return Err(io::Error::other("the request passes its bound"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_budget_refuses_what_it_cannot_hold_before_it_is_built() {
        let mut budget = Budget { left: 10 };
        budget.take(4).unwrap();
        assert_eq!(budget.left, 6);
        assert_eq!(
            budget.take(7),
            Err(RequestError::Refused(RefusedReason::RequestTooLarge))
        );
        let args: JsonObject = serde_json::from_value(json!({"k": "v"})).unwrap();
        let mut budget = Budget { left: 9 };
        assert_eq!(budget.arguments(&args).unwrap(), r#"{"k":"v"}"#);
        assert_eq!(budget.left, 0);
        let mut budget = Budget { left: 8 };
        assert_eq!(
            budget.arguments(&args),
            Err(RequestError::Refused(RefusedReason::RequestTooLarge))
        );
    }
}
