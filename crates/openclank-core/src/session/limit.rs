//! `exec`'s spending limit: the session and its agents count each request
//! as it ends and send none once the count reaches the limit. Nothing is
//! reserved, so replies already on their way can take it past.

use std::sync::{Arc, Mutex};

use super::commands::Refusal;
use super::{Session, SessionError};
use crate::record::{GoalStop, Money, TurnEnd};

/// A run's limit and what the run has spent, shared by the session and its
/// agents.
pub(super) struct Limit {
    pub(super) usd: Money,
    spent: Mutex<Money>,
}

impl Limit {
    pub(super) fn spent(&self) -> Money {
        self.spent.lock().map_or(self.usd, |spent| *spent)
    }

    pub(super) fn reached(&self) -> bool {
        self.spent() >= self.usd
    }
}

impl Session {
    /// The session with this run's spending, its agents' included, limited
    /// to `usd`, if given.
    #[must_use]
    pub fn with_spend_limit(mut self, usd: Option<Money>) -> Self {
        let spent = Mutex::new(Money::ZERO);
        self.limit = usd.map(|usd| Arc::new(Limit { usd, spent }));
        self
    }

    pub(super) fn limit_reached(&self) -> bool {
        self.limit.as_deref().is_some_and(Limit::reached)
    }

    /// Counts what a request that ended cost.
    pub(super) fn count_spend(&self, cost: Option<Money>) {
        if let (Some(limit), Some(cost)) = (&self.limit, cost)
            && let Ok(mut spent) = limit.spent.lock()
        {
            *spent = spent.checked_add(cost).unwrap_or(limit.usd);
        }
    }

    /// At the end of a run that reached its limit and stopped something
    /// there, a failed turn, an agent or a goal: says how to go on, stops
    /// the goal, and makes the run's result an error.
    pub(super) fn stop_at_limit(&mut self, last: &mut Option<TurnEnd>) -> Result<(), SessionError> {
        let Some(usd) = self
            .limit
            .as_deref()
            .filter(|limit| limit.reached())
            .map(|limit| limit.usd)
        else {
            return Ok(());
        };
        if *last != Some(TurnEnd::Error) && self.background.is_empty() && self.goal.is_none() {
            return Ok(());
        }
        let line = format!(
            "stopped at the ${usd} limit; to go on: openclank exec --continue --max-budget-usd {usd} \"<what to do next>\""
        );
        self.refuse(Refusal::Budget, &line)?;
        if self.goal.is_some() {
            self.stop_goal(GoalStop::Limit { usd })?;
        }
        *last = Some(TurnEnd::Error);
        Ok(())
    }
}
