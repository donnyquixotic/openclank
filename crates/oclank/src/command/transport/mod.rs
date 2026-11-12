//! Supervisor specs use one whole JSON document; cancellation uses bounded frames on a separate
//! channel. Native owners handle descriptor closure and process state.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

mod wire;

/// Payload bytes, excluding the four-byte length and one-byte tag.
pub(crate) const MAX_PAYLOAD_BYTES: usize = 65_536;

/// Phase-C launch inputs; serialization can borrow the retained invocation and environment.
///
/// Deserialization owns its fields. This spec makes no grant or confinement claim.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SandboxSpec<'a> {
    /// The selected lookup spelling, passed directly to execve.
    pub(crate) lookup: Cow<'a, str>,
    /// Includes the model's unchanged argv[0].
    pub(crate) argv: Cow<'a, [String]>,
    pub(crate) cwd: Cow<'a, str>,
    pub(crate) environment: Cow<'a, BTreeMap<String, String>>,
    pub(crate) timeout_ms: u64,
    /// Checked against the supervisor's parent after installing the parent-death signal.
    pub(crate) engine_pid: u32,
}

/// EOF on the control channel separately means the engine is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Control {
    Cancel,
}

/// Rejections carry no spec, metadata or output bytes, even from an underlying I/O error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TransportError {
    #[error("supervisor transport I/O failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("supervisor transport JSON failed")]
    Json,
    #[error("supervisor frame length is invalid")]
    Length,
    #[error("supervisor frame tag is unknown")]
    Tag,
    #[error("supervisor frame header is truncated")]
    Header,
    #[error("supervisor frame body is truncated")]
    Body,
    #[error("supervisor control payload is invalid")]
    Control,
}

impl TransportError {
    fn io(error: &io::Error) -> Self {
        Self::Io(error.kind())
    }

    fn json(error: &serde_json::Error) -> Self {
        error.io_error_kind().map_or(Self::Json, Self::Io)
    }
}

/// Reads exactly one document through EOF; closing descriptor zero belongs to the native owner.
///
/// # Errors
///
/// Returns a value-free JSON or I/O classification, including trailing documents.
pub(crate) fn read_spec(reader: impl Read) -> Result<SandboxSpec<'static>, TransportError> {
    serde_json::from_reader(wire::RetryRead(reader)).map_err(|error| TransportError::json(&error))
}

/// Writes the exact borrowed spec as compact JSON; the caller closes the pipe to send EOF.
///
/// # Errors
///
/// Returns a value-free JSON or I/O classification.
pub(crate) fn write_spec(writer: impl Write, spec: &SandboxSpec<'_>) -> Result<(), TransportError> {
    serde_json::to_writer(writer, spec).map_err(|error| TransportError::json(&error))
}

/// Reads an empty cancel frame, or clean EOF when the engine closes its control pipe.
///
/// # Errors
///
/// Refuses malformed, nonempty or unknown control frames and I/O failures.
pub(crate) fn read_control(reader: impl Read) -> Result<Option<Control>, TransportError> {
    let Some((tag, payload)) = wire::read(reader)? else {
        return Ok(None);
    };
    if tag != 1 {
        return Err(TransportError::Tag);
    }
    if !payload.is_empty() {
        return Err(TransportError::Control);
    }
    Ok(Some(Control::Cancel))
}

/// Writes the single empty cancel message.
///
/// # Errors
///
/// Returns an I/O failure after any partial write.
pub(crate) fn write_control(writer: impl Write, control: Control) -> Result<(), TransportError> {
    match control {
        Control::Cancel => wire::write(writer, 1, &[]),
    }
}

#[cfg(test)]
mod tests;
