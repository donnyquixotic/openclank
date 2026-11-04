//! Value-free output-read diagnostics that retain native causes internally.

use std::fmt;
use std::io;

/// A retained view failed without exposing its pending result.
#[expect(missing_docs, reason = "plain error variants: names carry the meaning")]
#[derive(thiserror::Error)]
pub enum OutputReadError {
    /// No owning capture, or stored bytes failed length/UTF-8 validation.
    #[error("output no longer retained")]
    Unavailable,
    /// Native missing-file cause; the view is unavailable.
    #[error("output no longer retained")]
    Missing(#[source] io::Error),
    /// Other filesystem failures retain their native cause.
    #[error("output no longer retained")]
    Io(#[source] io::Error),
    #[error("requested line range is unavailable")]
    RangeUnavailable,
    #[error("Read cancelled.")]
    Cancelled,
    #[error("Read timed out.")]
    TimedOut,
}

impl From<io::Error> for OutputReadError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::NotFound {
            Self::Missing(error)
        } else {
            Self::Io(error)
        }
    }
}

impl fmt::Debug for OutputReadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => formatter.write_str("Unavailable"),
            Self::Missing(source) => formatter
                .debug_tuple("Missing")
                .field(&source.kind())
                .finish(),
            Self::Io(source) => formatter.debug_tuple("Io").field(&source.kind()).finish(),
            Self::RangeUnavailable => formatter.write_str("RangeUnavailable"),
            Self::Cancelled => formatter.write_str("Cancelled"),
            Self::TimedOut => formatter.write_str("TimedOut"),
        }
    }
}
