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

impl SessionId {
    /// A new id, which sorts after every id this process made before it.
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Why a string is not a valid value of a validated record type.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidValue {
    #[error("not a BLAKE3 hash")]
    Hash,
    #[error("not a money amount")]
    Money,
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
    /// The hash of `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(blake3::hash(bytes).to_hex().to_string())
    }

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

    /// The amount in billionths of a dollar, exactly, since an amount has at
    /// most nine fractional digits; `None` for a negative amount.
    pub(crate) fn nanos(self) -> Option<u128> {
        let mantissa = u128::try_from(self.0.mantissa()).ok()?;
        mantissa.checked_mul(10_u128.checked_pow(9_u32.checked_sub(self.0.scale())?)?)
    }

    /// The amount of `nanos` billionths of a dollar, or `None` beyond the
    /// range.
    pub(crate) fn from_nanos(nanos: u128) -> Option<Self> {
        let amount = Decimal::try_from_i128_with_scale(i128::try_from(nanos).ok()?, 9).ok()?;
        Self::in_range(amount).then_some(Self(amount.normalize()))
    }

    /// The exact sum of two amounts, or `None` beyond the range.
    #[must_use]
    pub fn checked_add(self, other: Self) -> Option<Self> {
        let sum = self.0.checked_add(other.0)?;
        Self::in_range(sum).then_some(Self(sum))
    }

    /// The exact difference of two amounts, or `None` beyond the range.
    #[must_use]
    pub fn checked_sub(self, other: Self) -> Option<Self> {
        let difference = self.0.checked_sub(other.0)?;
        Self::in_range(difference).then_some(Self(difference))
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

/// Token counts as reported by a provider: fresh input, output, and the
/// input read from or written to a cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Prompt tokens billed at the input price.
    pub input: u64,
    /// Generated tokens, reasoning included.
    pub output: u64,
    pub cache_read: u64,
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

impl Usage {
    /// The sum of two usages, each count saturating; reported when either
    /// was.
    #[must_use]
    pub const fn saturating_add(self, more: Self) -> Self {
        Self {
            input: self.input.saturating_add(more.input),
            output: self.output.saturating_add(more.output),
            cache_read: self.cache_read.saturating_add(more.cache_read),
            cache_write: self.cache_write.saturating_add(more.cache_write),
            reported: self.reported || more.reported,
        }
    }
}

impl Cost {
    /// The sum of two costs, or `None` when either part passes the range of
    /// money.
    #[must_use]
    pub fn checked_add(self, more: Self) -> Option<Self> {
        Some(Self {
            charged: self.charged.checked_add(more.charged)?,
            uncertain: self.uncertain.checked_add(more.uncertain)?,
        })
    }
}

/// The class of a tool or request failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    /// An internal consistency failure before any effect.
    PreExecution,
    /// The tool ran and failed.
    Execution,
    Io,
    Timeout,
    Cancelled,
    Retryable,
    Final,
    /// The request needs something the adapter or model lacks.
    Unsupported,
}

/// A classified failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    pub class: ErrorClass,
    /// At most 4 KiB.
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

    /// The key of a field of the record `seq`, such as `12-block-3`.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidValue::PayloadKey`] for a field that does not have
    /// the shape of a key, which is also what a key read from a file must
    /// have.
    pub fn of_field(seq: Seq, field: &str) -> Result<Self, InvalidValue> {
        Self::try_from(format!("{}-{field}", seq.0))
    }

    /// The key of the undo baseline the `tool_intent` at `seq` owns,
    /// `<seq>-preimage`.
    #[must_use]
    pub fn baseline(seq: Seq) -> Self {
        Self(format!("{}{BASELINE_SUFFIX}", seq.0))
    }

    /// What the payload holds: the first name after its owner's seq, such
    /// as `block` in `12-block-3`.
    #[must_use]
    pub fn kind(&self) -> &str {
        self.0.split('-').nth(1).unwrap_or_default()
    }

    /// The seq of the intent owning this key, when it names an undo
    /// baseline.
    #[must_use]
    pub fn baseline_owner(&self) -> Option<Seq> {
        self.0.strip_suffix(BASELINE_SUFFIX)?.parse().ok().map(Seq)
    }
}

impl From<PayloadKey> for String {
    fn from(key: PayloadKey) -> Self {
        key.0
    }
}

/// What follows the owning seq in an undo baseline's key.
const BASELINE_SUFFIX: &str = "-preimage";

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
    pub payload: PayloadKey,
    pub bytes: u64,
    pub hash: ContentHash,
}

/// A field that is inline, or that was spilled to a payload file.
///
/// The reference is tried first when reading, so the writer must spill any
/// JSON value that would itself read as a reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Spill<T> {
    Spilled(PayloadRef),
    Inline(T),
}

/// A file's git mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Mode {
    #[serde(rename = "100644")]
    Regular,
    #[serde(rename = "100755")]
    Executable,
    #[serde(rename = "120000")]
    Symlink,
}

impl Mode {
    /// The mode as Git writes it, as the record holds it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "100644",
            Self::Executable => "100755",
            Self::Symlink => "120000",
        }
    }
}

impl<'de> Deserialize<'de> for Mode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mode = String::deserialize(deserializer)?;
        [Self::Regular, Self::Executable, Self::Symlink]
            .into_iter()
            .find(|known| known.as_str() == mode)
            .ok_or_else(|| serde::de::Error::custom("invalid file mode"))
    }
}

/// A path an edit changed, with its state on either side; null means absent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Touched {
    pub path: PathRef,
    pub before: Option<ContentHash>,
    pub after: Option<ContentHash>,
    pub mode_before: Option<Mode>,
    pub mode_after: Option<Mode>,
}

/// Retention of screened presentation, independent of the operation's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureState {
    /// All screened presentation was retained.
    Complete,
    /// The first and last parts were retained and the middle dropped.
    Sampled,
    /// An input or publication failure; safely published text may remain.
    Failed,
}

/// The capture of one output stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureStream {
    pub state: CaptureState,
    /// Raw source bytes accepted before UTF-8 conversion and screening.
    pub bytes_total: u64,
    /// Committed UTF-8 payload bytes, including any omission marker.
    pub bytes_retained: u64,
}

/// The capture of a command's output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capture {
    pub stdout: CaptureStream,
    pub stderr: CaptureStream,
}

/// How a delegated child ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvelopeStatus {
    Completed,
    Failed,
    Cancelled,
    /// A crash cut the child short.
    Interrupted,
    /// The child's final output did not satisfy the envelope.
    InvalidOutput,
    Unreadable,
}

/// The bounded result a delegated child returns to its parent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub status: EnvelopeStatus,
    /// At most 64 KiB inline.
    pub findings: Spill<String>,
    /// The paths the child reports as affected: the leading ones, up to
    /// 64 KiB of JSON.
    pub paths: Vec<PathRef>,
    /// How many affected paths `paths` leaves out; absent when none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub paths_omitted: u64,
    pub transcript: SessionId,
    /// The child's totals, which settle its reservation in the parent.
    pub usage: Usage,
    pub cost_usd: Cost,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes the field by reference"
)]
const fn is_zero(count: &u64) -> bool {
    *count == 0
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
    pub pid: u32,
    /// In the platform's clock ticks since boot.
    pub start_time: u64,
    pub boot_id: String,
}

/// A permission rule in the grammar of the rules contract, kept as data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rule(pub JsonObject);

/// A record in some session, used where a reference crosses sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct SessionSeq {
    pub session: SessionId,
    pub seq: Seq,
}

#[derive(Deserialize)]
struct SessionSeqFields {
    session: SessionId,
    seq: Seq,
}

impl<'de> Deserialize<'de> for SessionSeq {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let SessionSeqFields { session, seq } = super::decode::object(deserializer)?;
        Ok(Self { session, seq })
    }
}
