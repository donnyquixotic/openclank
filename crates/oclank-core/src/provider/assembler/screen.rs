//! Screening what a provider sends before anything keeps it: serialization
//! that would pass a bound, and adapter error text that would cross the
//! boundary unredacted.

use std::io;

use serde::Serialize;

use super::super::{ProviderError, UsageSeen};
use crate::redact::{Redactor, presentable};

/// A writer that refuses to hold more than its cap, so a serialization that
/// would pass a bound stops before the bytes past it exist.
struct Capped {
    bytes: Vec<u8>,
    cap: usize,
}

impl io::Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + buf.len() > self.cap {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `value` serialized, or `None` when it would pass `cap` bytes or does not
/// serialize.
pub(super) fn serialized_within<T: Serialize>(value: &T, cap: usize) -> Option<String> {
    let mut writer = Capped {
        bytes: Vec::new(),
        cap,
    };
    serde_json::to_writer(&mut writer, value).ok()?;
    String::from_utf8(writer.bytes).ok()
}

/// An adapter's error with its text screened and the usage replaced by
/// `usage`, the assembler's own, which alone follows the finality rule. Text
/// that carries a credential in any form is withheld whole: redacting first
/// could cut a match short and hide what the rest still shows.
pub(super) fn screened_error(
    redactor: &Redactor,
    error: ProviderError,
    usage: UsageSeen,
) -> ProviderError {
    let screen = |text: String| presentable(redactor, &text);
    match error {
        ProviderError::Refused { reason } => ProviderError::Refused { reason },
        ProviderError::Unsupported { capability } => ProviderError::Unsupported {
            capability: screen(capability),
        },
        ProviderError::Status {
            code,
            retry_after,
            body_excerpt,
            ..
        } => ProviderError::Status {
            code,
            retry_after,
            body_excerpt: screen(body_excerpt),
            usage,
        },
        ProviderError::Transport { reason, .. } => ProviderError::Transport {
            reason: screen(reason),
            usage,
        },
        ProviderError::InvalidDelivery { reason, .. } => {
            ProviderError::InvalidDelivery { reason, usage }
        }
        ProviderError::Cancelled { .. } => ProviderError::Cancelled { usage },
    }
}
