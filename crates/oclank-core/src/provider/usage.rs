//! Usage and money: the counts a stream reports, the one conversion that
//! settles them into the record's `Usage`, and the cost and reservation of a
//! request, computed exactly and rounded once at the end.

use rust_decimal::Decimal;

use crate::record::{Money, Usage};

/// Token counts as a stream reports them, each absent until the adapter has
/// seen it.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
}

/// The usage a response or a failed request saw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageSeen {
    /// Set only when the final usage was accepted after the stop and passed
    /// validation; the only counts that settle anything.
    pub final_usage: Option<PendingUsage>,
    /// The last progress counts, for display only.
    pub progress: Option<PendingUsage>,
}

impl UsageSeen {
    /// The usage the record settles by, from the final counts alone: it is
    /// reported only when they hold both `input` and `output`, absent cache
    /// counts are zero, and otherwise every count is zero. Progress counts
    /// never settle anything, so an attempt cut after complete-looking
    /// progress keeps its whole reservation as uncertain.
    #[must_use]
    pub fn settled(&self) -> Usage {
        let Some(counts) = self.final_usage else {
            return Usage::default();
        };
        let (Some(input), Some(output)) = (counts.input, counts.output) else {
            return Usage::default();
        };
        Usage {
            input,
            output,
            cache_read: counts.cache_read.unwrap_or(0),
            cache_write: counts.cache_write.unwrap_or(0),
            reported: true,
        }
    }
}

/// A model's prices in US dollars per million tokens; a missing cache price
/// charges those tokens at the input price.
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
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

    /// What a request reserves before it leaves: its estimated input and its
    /// whole output limit, plus the estimate again as cache writes where the
    /// endpoint takes explicit breakpoints; rounded once like a cost.
    #[must_use]
    pub fn reservation(
        &self,
        estimated_input: u64,
        output_limit: u32,
        breakpoints: bool,
    ) -> Option<Money> {
        let cache_write = if breakpoints { estimated_input } else { 0 };
        let terms = [
            (estimated_input, self.input),
            (u64::from(output_limit), self.output),
            (cache_write, self.cache_write.unwrap_or(self.input)),
        ];
        sum(&terms)
    }
}

/// The exact sum of `tokens × price per million / 1,000,000` over `terms`,
/// rounded once.
fn sum(terms: &[(u64, Money)]) -> Option<Money> {
    let million = Decimal::from(1_000_000_u32);
    let mut total = Decimal::ZERO;
    for &(tokens, price) in terms {
        let term = Decimal::from(tokens).checked_mul(price.decimal())?;
        total = total.checked_add(term.checked_div(million)?)?;
    }
    Money::rounded(total)
}

#[cfg(test)]
mod tests;
