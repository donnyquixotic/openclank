//! The supervisor exchanges one JSON spec and bounded report/control frames; process ownership
//! and sequencing belong to its native callers.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};

use oclank_core::record::Exit;
use serde::{Deserialize, Serialize};

pub(super) mod decoder;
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

/// Raw command-stream accounting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StreamReport {
    /// Raw bytes read from the command's stream.
    pub(crate) bytes: u64,
    /// Reading the source pipe failed.
    pub(crate) input_failed: bool,
}

/// Which stopping condition the supervisor observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Completion {
    Exited,
    TimedOut,
    Cancelled,
}

/// Whether anything of a command's process tree may have outlived it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Ownership {
    /// Every descendant was accounted for.
    Known,
    /// A descendant may have outlived the supervisor.
    Unknown,
}

/// A terminal account of the command and its descendant tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunReport {
    pub(crate) exit: Exit,
    pub(crate) completion: Completion,
    pub(crate) ownership: Ownership,
    pub(crate) stdout: StreamReport,
    pub(crate) stderr: StreamReport,
}

/// The supervisor's identity, stable across pid reuse.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProcessIdentity {
    pub(crate) pid: u32,
    /// In the platform's clock ticks since boot.
    pub(crate) start_time: u64,
    pub(crate) boot_id: String,
}

/// The command child's identity after the target launch pipe closes successfully.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Started {
    pub(crate) pid: u32,
    pub(crate) pgid: u32,
}

/// A pre-exec setup failure, not the supervisor's own exit status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LaunchError {
    /// The helper's one-byte launch-step code.
    pub(crate) step: u8,
    pub(crate) errno: i32,
}

/// Reports are sequenced by the client; raw stream bytes have no Debug representation.
pub(crate) enum ReportFrame<'a> {
    Identity(ProcessIdentity),
    Started(Started),
    Stdout(Cow<'a, [u8]>),
    Stderr(Cow<'a, [u8]>),
    LaunchError(LaunchError),
    Report(RunReport),
}

/// EOF on the control channel separately means the engine is gone.
#[cfg(test)]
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
    #[cfg(test)]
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

/// Reads one report, distinguishing clean EOF from a partial frame without resynchronizing.
///
/// # Errors
///
/// Refuses invalid lengths/tags, malformed metadata, truncated frames and I/O failures.
#[cfg(test)]
pub(crate) fn read_report(
    reader: impl Read,
) -> Result<Option<ReportFrame<'static>>, TransportError> {
    let Some((tag, payload)) = wire::read(reader)? else {
        return Ok(None);
    };
    decode_report(tag, payload).map(Some)
}

fn decode_report(tag: u8, payload: Vec<u8>) -> Result<ReportFrame<'static>, TransportError> {
    let frame = match tag {
        1 => ReportFrame::Identity(metadata(&payload)?),
        2 => ReportFrame::Started(metadata(&payload)?),
        3 => ReportFrame::Stdout(payload.into()),
        4 => ReportFrame::Stderr(payload.into()),
        5 => ReportFrame::LaunchError(metadata(&payload)?),
        6 => ReportFrame::Report(metadata(&payload)?),
        _ => return Err(TransportError::Tag),
    };
    Ok(frame)
}

/// Writes one report with a length counting its tag and payload, not its header.
///
/// # Errors
///
/// Refuses payloads above 64 KiB before writing anything, or returns JSON/I/O failure.
pub(crate) fn write_report(
    writer: impl Write,
    frame: &ReportFrame<'_>,
) -> Result<(), TransportError> {
    match frame {
        ReportFrame::Identity(value) => write_metadata(writer, 1, value),
        ReportFrame::Started(value) => write_metadata(writer, 2, value),
        ReportFrame::Stdout(value) => wire::write(writer, 3, value),
        ReportFrame::Stderr(value) => wire::write(writer, 4, value),
        ReportFrame::LaunchError(value) => write_metadata(writer, 5, value),
        ReportFrame::Report(value) => write_metadata(writer, 6, value),
    }
}

/// Reads an empty cancel frame, or clean EOF when the engine closes its control pipe.
///
/// # Errors
///
/// Refuses malformed, nonempty or unknown control frames and I/O failures.
#[cfg(test)]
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
#[cfg(test)]
pub(crate) fn write_control(writer: impl Write, control: Control) -> Result<(), TransportError> {
    match control {
        Control::Cancel => wire::write(writer, 1, &[]),
    }
}

fn metadata<T: serde::de::DeserializeOwned>(payload: &[u8]) -> Result<T, TransportError> {
    serde_json::from_slice(payload).map_err(|_| TransportError::Json)
}

fn write_metadata(
    writer: impl Write,
    tag: u8,
    value: &impl Serialize,
) -> Result<(), TransportError> {
    let payload = serde_json::to_vec(value).map_err(|error| TransportError::json(&error))?;
    wire::write(writer, tag, &payload)
}

#[cfg(test)]
mod tests;
