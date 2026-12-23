//! The value types records are built from.

use std::fmt;
use std::str::FromStr;

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

/// A JSON object, the shape of tool arguments.
pub type JsonObject = Map<String, Value>;

/// The position of a record in its session's file, from 1 for the header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

impl fmt::Display for Seq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// An operation id: the [`Seq`] of the record that opened the operation.
pub type Op = Seq;

/// A session id, a UUID version 7, which sorts by creation time.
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

/// Why a string is not a session id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a session id")]
pub struct InvalidSessionId;

impl FromStr for SessionId {
    type Err = InvalidSessionId;

    /// Parses the canonical hyphenated form only, so an id names one
    /// directory.
    fn from_str(text: &str) -> Result<Self, InvalidSessionId> {
        let id = Uuid::try_parse(text).map_err(|_| InvalidSessionId)?;
        let canonical = id.hyphenated().to_string() == text;
        (canonical && id.get_version_num() == 7)
            .then_some(Self(id))
            .ok_or(InvalidSessionId)
    }
}

/// Why a string is not a money amount.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a money amount")]
pub struct InvalidMoney;

/// An exact amount of US dollars, written as a decimal string.
///
/// Amounts stay below a quintillion dollars, so that with nine fractional
/// digits a sum of two always fits the decimal's coefficient. Beyond that
/// range the decimal type rounds instead of failing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Money(Decimal);

impl Money {
    /// The amount as a person reads it, in dollars: whole, or else to two
    /// decimal places, or up to four when it needs them, and `<$0.0001` for
    /// less than that but more than nothing. Records keep every digit.
    #[must_use]
    pub fn shown(self) -> String {
        let mut rounded = self.0.round_dp(4).normalize();
        if rounded.scale() == 1 {
            rounded.rescale(2);
        }
        if rounded.is_zero() && !self.0.is_zero() {
            "<$0.0001".to_owned()
        } else {
            format!("${rounded}")
        }
    }

    /// Nothing at all.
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
}

impl FromStr for Money {
    type Err = InvalidMoney;

    fn from_str(text: &str) -> Result<Self, InvalidMoney> {
        match Decimal::from_str_exact(text) {
            Ok(amount) if amount.scale() <= 9 && Self::in_range(amount) => Ok(Self(amount)),
            _ => Err(InvalidMoney),
        }
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl TryFrom<String> for Money {
    type Error = InvalidMoney;

    fn try_from(text: String) -> Result<Self, InvalidMoney> {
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
}

impl Usage {
    /// The sum of two usages, each count saturating.
    #[must_use]
    pub const fn saturating_add(self, more: Self) -> Self {
        Self {
            input: self.input.saturating_add(more.input),
            output: self.output.saturating_add(more.output),
            cache_read: self.cache_read.saturating_add(more.cache_read),
            cache_write: self.cache_write.saturating_add(more.cache_write),
        }
    }
}

/// What a turn or a session has spent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spending {
    /// The cost of the usage whose price is known.
    pub usd: Money,
    /// Whether some usage was of a model without a price, so `usd` is not
    /// all of it.
    pub unpriced: bool,
}

impl Spending {
    /// This spending with one request's `cost` added, a cost of `None`
    /// meaning its price is unknown. Returns `None` when the sum passes the
    /// range of money.
    #[must_use]
    pub fn checked_add(self, cost: Option<Money>) -> Option<Self> {
        Some(match cost {
            Some(usd) => Self {
                usd: self.usd.checked_add(usd)?,
                ..self
            },
            None => Self {
                unpriced: true,
                ..self
            },
        })
    }
}

/// The class of a tool or request failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    /// Found before the tool ran.
    PreExecution,
    /// The tool ran and failed.
    Execution,
    Io,
    Timeout,
    Cancelled,
    /// Another attempt follows, or the connection failed after the last.
    Retryable,
    Final,
    /// The request needs something the adapter or model lacks.
    Unsupported,
    /// The endpoint refused the key or the account's credit, or doesn't
    /// serve the model: an answer only you can fix.
    Refused,
    /// The endpoint was still limiting or failing after the last attempt,
    /// or asked for a longer wait than is honored.
    Limited,
}

/// A classified failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    pub class: ErrorClass,
    /// At most 4 KiB.
    pub message: String,
}
