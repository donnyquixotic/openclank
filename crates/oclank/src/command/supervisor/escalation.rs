//! Stop escalation preserves its first grace and bounds KILL retries together with command reaping. Native membership checks and signal delivery remain with the process owner.

use std::time::{Duration, Instant};

use rustix::process::Signal;

/// Time from the first stopping condition until KILL becomes eligible.
const TERM_GRACE: Duration = Duration::from_secs(5);
/// One window covers KILL-delivery retries and consuming the command's exit.
const KILL_REAP_WINDOW: Duration = Duration::from_secs(2);

/// Tracks pending signal delivery separately from the wait for command exit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Escalation {
    #[default]
    Idle,
    TermPending {
        grace: Instant,
    },
    Grace {
        deadline: Instant,
    },
    Killing {
        deadline: Instant,
    },
    Killed {
        deadline: Instant,
    },
}

/// Ends escalation when its clock cannot represent a deadline or reaping is overdue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum EscalationError {
    #[error("command escalation deadline cannot be represented")]
    DeadlineOverflow,
    #[error("command reaping timed out")]
    Expired,
}

impl Escalation {
    /// Starts the first TERM grace, returning false for every subsequent stop request.
    ///
    /// # Errors
    ///
    /// Returns an unrepresentable grace deadline, leaving the state idle.
    pub(super) fn stop(&mut self, now: Instant) -> Result<bool, EscalationError> {
        if !matches!(*self, Self::Idle) {
            return Ok(false);
        }
        *self = Self::TermPending {
            grace: now
                .checked_add(TERM_GRACE)
                .ok_or(EscalationError::DeadlineOverflow)?,
        };
        Ok(true)
    }

    /// The next grace or reap deadline, absent before the first stopping condition.
    pub(super) const fn deadline(&self) -> Option<Instant> {
        match *self {
            Self::Idle => None,
            Self::TermPending { grace: deadline }
            | Self::Grace { deadline }
            | Self::Killing { deadline }
            | Self::Killed { deadline } => Some(deadline),
        }
    }

    /// Selects a signal attempt and fixes the reap deadline before the first KILL attempt.
    ///
    /// An interrupted native operation leaves that attempt pending. The owner calls `sent`
    /// only after successful delivery and stops polling when it reaps the command.
    ///
    /// # Errors
    ///
    /// Returns an unrepresentable deadline or an expired KILL/reap window.
    pub(super) fn poll(&mut self, now: Instant) -> Result<Option<Signal>, EscalationError> {
        match *self {
            Self::TermPending { grace } if now < grace => Ok(Some(Signal::TERM)),
            Self::Grace { deadline } if now < deadline => Ok(None),
            Self::TermPending { .. } | Self::Grace { .. } => {
                *self = Self::Killing {
                    deadline: now
                        .checked_add(KILL_REAP_WINDOW)
                        .ok_or(EscalationError::DeadlineOverflow)?,
                };
                Ok(Some(Signal::KILL))
            }
            Self::Killing { deadline } | Self::Killed { deadline } if now >= deadline => {
                Err(EscalationError::Expired)
            }
            Self::Killing { .. } => Ok(Some(Signal::KILL)),
            Self::Idle | Self::Killed { .. } => Ok(None),
        }
    }

    /// Acknowledges the pending signal without moving either deadline; otherwise has no effect.
    pub(super) const fn sent(&mut self) {
        match *self {
            Self::TermPending { grace } => *self = Self::Grace { deadline: grace },
            Self::Killing { deadline } => *self = Self::Killed { deadline },
            Self::Idle | Self::Grace { .. } | Self::Killed { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests;
