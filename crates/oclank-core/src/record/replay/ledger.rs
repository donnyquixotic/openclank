//! What a session has spent, by what the records can prove.

use super::super::{Cost, Money};
use super::operations::Operations;

/// Spending, split by certainty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    /// Computed from reported usage.
    pub charged: Money,
    /// Kept on the books: transmitted attempts without reported usage, open
    /// reservations, and a delegated child's cap until its outcome settles it.
    pub uncertain: Money,
}

impl From<Ledger> for Cost {
    fn from(ledger: Ledger) -> Self {
        Self {
            charged: ledger.charged,
            uncertain: ledger.uncertain,
        }
    }
}

/// The ledger would pass the range money can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the session's spending exceeds the range of money")]
pub struct LedgerOverflow;

impl Ledger {
    fn add(&mut self, cost: Cost) -> Result<(), LedgerOverflow> {
        let total = Cost::from(*self).checked_add(cost).ok_or(LedgerOverflow)?;
        (self.charged, self.uncertain) = (total.charged, total.uncertain);
        Ok(())
    }

    fn add_uncertain(&mut self, amount: Money) -> Result<(), LedgerOverflow> {
        self.add(Cost {
            charged: Money::ZERO,
            uncertain: amount,
        })
    }

    /// What a budget check counts: everything charged and everything that
    /// might have been.
    #[must_use]
    pub fn committed(&self) -> Option<Money> {
        self.charged.checked_add(self.uncertain)
    }

    /// Sums the spending `operations` record. An attempt's outcome states
    /// what became of its reservation, zero for one that never left the host,
    /// and an attempt without one keeps its whole reservation.
    pub(super) fn of(operations: &Operations) -> Result<Self, LedgerOverflow> {
        let mut ledger = Self::default();
        for attempt in operations.requests.values().flat_map(|a| a.values()) {
            match &attempt.outcome {
                Some(outcome) => ledger.add(outcome.cost_usd)?,
                None => ledger.add_uncertain(attempt.reserved.reservation_usd)?,
            }
        }
        for tool in operations.tools.values() {
            let cap = tool
                .intent
                .as_ref()
                .and_then(|intent| intent.child_budget_usd.flatten());
            let envelope = tool
                .outcome
                .as_ref()
                .and_then(|outcome| outcome.envelope.as_ref());
            match (envelope, cap) {
                (Some(envelope), _) => ledger.add(envelope.cost_usd)?,
                (None, Some(cap)) => ledger.add_uncertain(cap)?,
                (None, None) => {}
            }
        }
        // A budget check adds the two, so their sum has to fit as well.
        ledger.committed().ok_or(LedgerOverflow)?;
        Ok(ledger)
    }
}
