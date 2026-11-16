//! When a running tool stops: on cancellation of its turn, or at its
//! deadline, whichever comes first.

use std::time::Instant;

use tokio_util::sync::CancellationToken;

/// Why a tool stopped before it finished.
#[expect(missing_docs, reason = "the variants are the two stop conditions")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Stopped {
    #[error("the call was cancelled")]
    Cancelled,
    #[error("the call reached its deadline")]
    TimedOut,
}

/// A running call's stop conditions, which it checks cooperatively.
#[derive(Clone, Debug)]
pub struct Stop {
    cancel: CancellationToken,
    deadline: Instant,
}

impl Stop {
    /// Stops on `cancel` or at `deadline`.
    #[must_use]
    pub const fn new(cancel: CancellationToken, deadline: Instant) -> Self {
        Self { cancel, deadline }
    }

    /// The instant the call must stop by.
    #[must_use]
    pub const fn deadline(&self) -> Instant {
        self.deadline
    }

    /// The turn's cancellation, which a bounded native step observes.
    #[must_use]
    pub const fn cancel(&self) -> &CancellationToken {
        &self.cancel
    }

    /// Whether the call should stop now; cancellation wins over the
    /// deadline when both apply.
    ///
    /// # Errors
    ///
    /// Returns [`Stopped`] once the turn is cancelled or the deadline passed.
    pub fn check(&self) -> Result<(), Stopped> {
        if self.cancel.is_cancelled() {
            Err(Stopped::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(Stopped::TimedOut)
        } else {
            Ok(())
        }
    }
}
