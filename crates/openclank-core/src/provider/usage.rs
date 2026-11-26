//! Usage and money: the counts a stream reports, the one conversion into the
//! record's `Usage`, and what a request costs, computed exactly and rounded
//! once at the end.

use crate::record::{Money, Usage};

/// Token counts as a stream reports them, each absent until the adapter has
/// seen it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingUsage {
    /// Prompt tokens billed at the input price, cached ones excluded.
    pub input: Option<u64>,
    /// Every generated token, reasoning included.
    pub output: Option<u64>,
    /// Prompt tokens served from a cache.
    pub cache_read: Option<u64>,
    /// Prompt tokens written to a cache.
    pub cache_write: Option<u64>,
}

/// The latest counts a response or a failed request reported, final or
/// not: the usage known so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageSeen(pub Option<PendingUsage>);

impl UsageSeen {
    /// The usage the record keeps, an absent count being zero.
    #[must_use]
    pub fn usage(&self) -> Usage {
        let counts = self.0.unwrap_or_default();
        Usage {
            input: counts.input.unwrap_or(0),
            output: counts.output.unwrap_or(0),
            cache_read: counts.cache_read.unwrap_or(0),
            cache_write: counts.cache_write.unwrap_or(0),
        }
    }
}

/// A model's prices in US dollars per million tokens; a missing cache price
/// charges those tokens at the input price.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prices {
    pub input: Money,
    pub output: Money,
    pub cache_read: Option<Money>,
    pub cache_write: Option<Money>,
}

impl Prices {
    /// What `usage` costs, each term exact and the sum rounded half-up to
    /// nine fractional digits once; `None` beyond the range of money.
    #[must_use]
    pub fn cost(&self, usage: &Usage) -> Option<Money> {
        let terms = [
            (usage.input, self.input),
            (usage.output, self.output),
            (usage.cache_read, self.cache_read.unwrap_or(self.input)),
            (usage.cache_write, self.cache_write.unwrap_or(self.input)),
        ];
        sum(&terms)
    }
}

/// The exact sum of `tokens × price per million / 1,000,000` over `terms`,
/// rounded half-up to nine fractional digits once.
///
/// A price in billionths of a dollar times a token count is an exact integer
/// in units of 10⁻¹⁵ dollars, so the whole sum is exact in integers. A term
/// or sum that passes `u128` is far beyond the range of money anyway.
fn sum(terms: &[(u64, Money)]) -> Option<Money> {
    // Per million tokens, in billionths of a dollar: a millionth of a
    // billionth per token.
    const PER_NANO: u128 = 1_000_000;
    let mut femtos: u128 = 0;
    for &(tokens, price) in terms {
        let term = u128::from(tokens).checked_mul(price.nanos()?)?;
        femtos = femtos.checked_add(term)?;
    }
    let nanos = femtos / PER_NANO + u128::from(femtos % PER_NANO >= PER_NANO / 2);
    Money::from_nanos(nanos)
}

#[cfg(test)]
mod tests;
