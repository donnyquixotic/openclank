//! The shared value types the record bodies are built from.

use std::fmt;
use std::str::FromStr;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

/// A JSON object, the shape of tool arguments and rules.
pub type JsonObject = Map<String, Value>;

/// A platform path as rendered for the record, at most 4 KiB.
pub type PathRef = String;

/// The position of a record in its session, continuous across segments.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

/// An operation id: the [`Seq`] of the record that opened the operation.
pub type Op = Seq;

/// A session id, a UUID version 7 in canonical form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub Uuid);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Why a string is not a valid value of a validated record type.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidValue {
    /// The string is not 64 lowercase hexadecimal characters.
    #[error("not a BLAKE3 hash")]
    Hash,
    /// The string is not a decimal of at most nine fractional digits.
    #[error("not a money amount")]
    Money,
    /// The string does not have the shape of a payload key.
    #[error("not a payload key")]
    PayloadKey,
}

/// A BLAKE3 hash in lowercase hexadecimal.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ContentHash(String);

impl TryFrom<String> for ContentHash {
    type Error = InvalidValue;

    fn try_from(text: String) -> Result<Self, InvalidValue> {
        let is_lowercase_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if text.len() == 64 && text.bytes().all(is_lowercase_hex) {
            Ok(Self(text))
        } else {
            Err(InvalidValue::Hash)
        }
    }
}

impl ContentHash {
    /// The hexadecimal text of the hash.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An exact amount of US dollars, written as a decimal string.
///
/// Amounts stay below a quintillion dollars, so that with nine fractional
/// digits a sum of two always fits the decimal's coefficient. Beyond that
/// range the decimal type rounds instead of failing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Money(Decimal);

impl Money {
    /// Nothing at all, the amount of a released reservation.
    pub const ZERO: Self = Self(Decimal::ZERO);

    /// One past the largest amount.
    const LIMIT: Decimal = Decimal::from_parts(0xA764_0000, 0x0DE0_B6B3, 0, false, 0);

    fn in_range(amount: Decimal) -> bool {
        amount.abs() < Self::LIMIT
    }

    /// The exact sum of two amounts, or `None` beyond the range.
    #[must_use]
    pub fn checked_add(self, other: Self) -> Option<Self> {
        let sum = self.0.checked_add(other.0)?;
        Self::in_range(sum).then_some(Self(sum))
    }
}

impl FromStr for Money {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, InvalidValue> {
        match Decimal::from_str_exact(text) {
            Ok(amount) if amount.scale() <= 9 && Self::in_range(amount) => Ok(Self(amount)),
            _ => Err(InvalidValue::Money),
        }
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl TryFrom<String> for Money {
    type Error = InvalidValue;

    fn try_from(text: String) -> Result<Self, InvalidValue> {
        text.parse()
    }
}

impl From<Money> for String {
    fn from(amount: Money) -> Self {
        amount.to_string()
    }
}

/// Token counts as reported by a provider; D5 defines the categories.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Prompt tokens billed at the input price.
    pub input: u64,
    /// Generated tokens, reasoning included.
    pub output: u64,
    /// Prompt tokens served from a cache.
    pub cache_read: u64,
    /// Prompt tokens written to a cache.
    pub cache_write: u64,
    /// Whether final usage was reported; when false every count is zero.
    pub reported: bool,
}

/// An amount spent, split by certainty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cost {
    /// Computed from reported usage.
    pub charged: Money,
    /// Kept on the books because usage is unknown.
    pub uncertain: Money,
}

/// The class of a tool or request failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    /// An internal consistency failure before any effect.
    PreExecution,
    /// The tool ran and failed.
    Execution,
    /// An input or output failure.
    Io,
    /// A time limit expired.
    Timeout,
    /// The user cancelled.
    Cancelled,
    /// A request failure the retry policy may retry.
    Retryable,
    /// A request failure that is never retried.
    Final,
    /// The request needs something the adapter or model lacks.
    Unsupported,
}

/// A classified failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    /// What kind of failure this was.
    pub class: ErrorClass,
    /// Presentation text, at most 4 KiB.
    pub message: String,
}

/// The name of a payload file under a session's `payloads/` directory.
///
/// A key is a record or operation number followed by dash-separated
/// lowercase names and numbers, so that a key read back from a file can
/// never name a path outside the directory.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct PayloadKey(String);

impl PayloadKey {
    /// The file name of the payload.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PayloadKey {
    type Error = InvalidValue;

    fn try_from(text: String) -> Result<Self, InvalidValue> {
        let mut parts = text.split('-');
        let owner = parts.next().unwrap_or_default();
        let is_number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        let is_name = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase());
        let mut rest = parts.peekable();
        if is_number(owner) && rest.peek().is_some() && rest.all(|p| is_name(p) || is_number(p)) {
            Ok(Self(text))
        } else {
            Err(InvalidValue::PayloadKey)
        }
    }
}

/// A reference to a field that lives in a payload file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayloadRef {
    /// The payload's key.
    pub payload: PayloadKey,
    /// The size of the payload file.
    pub bytes: u64,
    /// The hash of the payload file's bytes.
    pub hash: ContentHash,
}

/// A field that is inline, or that was spilled to a payload file.
///
/// The reference is tried first when reading, so the writer must spill any
/// JSON value that would itself read as a reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Spill<T> {
    /// The field lives in a payload file.
    Spilled(PayloadRef),
    /// The field is in the record.
    Inline(T),
}

/// A file's git mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// A regular file.
    #[serde(rename = "100644")]
    Regular,
    /// An executable file.
    #[serde(rename = "100755")]
    Executable,
    /// A symbolic link.
    #[serde(rename = "120000")]
    Symlink,
}

/// A path an edit changed, with its state on either side; null means absent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Touched {
    /// The path.
    pub path: PathRef,
    /// The hash before the change.
    pub before: Option<ContentHash>,
    /// The hash after the change.
    pub after: Option<ContentHash>,
    /// The mode before the change.
    pub mode_before: Option<Mode>,
    /// The mode after the change.
    pub mode_after: Option<Mode>,
}

/// How much of one output stream was retained.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureState {
    /// Every byte was retained.
    Complete,
    /// The first and last parts were retained and the middle dropped.
    Sampled,
    /// An input or output failure stopped retention.
    Failed,
}

/// The capture of one output stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureStream {
    /// How much was retained.
    pub state: CaptureState,
    /// What the command wrote.
    pub bytes_total: u64,
    /// What is in the payload file.
    pub bytes_retained: u64,
}

/// The capture of a command's output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capture {
    /// The standard output stream.
    pub stdout: CaptureStream,
    /// The standard error stream.
    pub stderr: CaptureStream,
}

/// How a delegated child ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvelopeStatus {
    /// The child finished its task.
    Completed,
    /// The child failed.
    Failed,
    /// The child was cancelled.
    Cancelled,
    /// A crash cut the child short.
    Interrupted,
    /// The child's final output did not satisfy the envelope.
    InvalidOutput,
    /// The child's records could not be read.
    Unreadable,
}

/// The bounded result a delegated child returns to its parent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// How the child ended.
    pub status: EnvelopeStatus,
    /// What the child reports, at most 64 KiB inline.
    pub findings: Spill<String>,
    /// The paths the child reports as affected.
    pub paths: Vec<PathRef>,
    /// The child's session.
    pub transcript: SessionId,
    /// The child's total usage.
    pub usage: Usage,
    /// The child's total cost.
    pub cost_usd: Cost,
}

/// What happened to an attempt's reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accounting {
    /// Usage was reported and the charge is the computed cost.
    Settled,
    /// The attempt provably never left the host; both amounts are zero.
    Released,
    /// The attempt was transmitted without reported usage.
    Uncertain,
    /// Resume wrote the outcome; the reservation stays uncertain.
    Interrupted,
}

/// The identity of a process, stable across pid reuse.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIdentity {
    /// The process id.
    pub pid: u32,
    /// The process start time, in the platform's clock ticks since boot.
    pub start_time: u64,
    /// The identifier of the boot the process started in.
    pub boot_id: String,
}

/// A permission rule in the grammar of the rules contract, kept as data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rule(pub JsonObject);

/// A record in some session, used where a reference crosses sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSeq {
    /// The session.
    pub session: SessionId,
    /// The record.
    pub seq: Seq,
}
