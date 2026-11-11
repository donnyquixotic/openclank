//! The contract between the session's admission of a read and the confined
//! file access that performs it. The session runs both steps on a worker
//! thread: preparation before the permission decision, from metadata alone,
//! and the read itself only after the operation's intent is durable.

use std::io;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::{ReadCall, ReadTool};
use crate::permissions::SecretExclusions;

/// Confined repository access for the read tools, supplied by the binary.
pub trait ReadBackend: Send + Sync {
    /// Whether this backend performs `tool`; a turn offers no other.
    fn implements(&self, tool: ReadTool) -> bool;

    /// Starts a turn: forgets the guidance earlier turns were given, and
    /// returns the repository guidance the turn's prefix carries, labeled
    /// by source, or nothing when there is none. `exclusions` is the live policy set.
    ///
    /// # Errors
    ///
    /// Returns [`ReadFailure`] when applicable guidance cannot be read
    /// whole, which starts no turn.
    fn turn_guidance(
        &self,
        exclusions: &SecretExclusions,
        stop: &Stop,
    ) -> Result<String, ReadFailure>;

    /// Prepares `call` under immutable effective user `exclusions` without releasing any content: it may inspect
    /// metadata to find that the call reaches an excluded path. A failure
    /// to prepare is kept in the prepared read and reported when it runs,
    /// so only an exclusion changes the permission decision. Preparation
    /// checks `stop` at bounded steps and, once it says to stop, returns
    /// promptly with the stop kept for the run to report: the engine waits
    /// for preparation before it settles a cancelled call. Prepared work owns its exclusion
    /// snapshot; later calls cannot change it.
    fn prepare(&self, call: &ReadCall, exclusions: &SecretExclusions, stop: &Stop) -> Prepared;
}

/// What preparing a call found.
pub enum Prepared {
    /// The call reaches a secret exclusion and is denied.
    Excluded,
    /// The call may run once its intent is durable.
    Ready(Box<dyn PreparedRead>),
}

/// A prepared call, run at most once.
pub trait PreparedRead {
    /// Performs the read, checking `stop` at bounded steps, and returns the
    /// bounded result the model receives.
    ///
    /// # Errors
    ///
    /// Returns [`ReadFailure`] when the read was stopped, failed on the file
    /// system, or could not be performed as asked.
    fn run(self: Box<Self>, stop: &Stop) -> Result<String, ReadFailure>;
}

/// Why a read did not produce a result.
#[derive(Debug, thiserror::Error)]
pub enum ReadFailure {
    /// Cancelled, or past its deadline.
    #[error(transparent)]
    Stopped(#[from] Stopped),
    /// The file system failed; the model is told the error's kind.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Fixed text, without file content, that the model receives.
    #[error("{0}")]
    Failed(String),
}

/// Why a read stopped before it finished.
#[expect(missing_docs, reason = "the variants are the two stop conditions")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Stopped {
    #[error("the read was cancelled")]
    Cancelled,
    #[error("the read reached its deadline")]
    TimedOut,
}

/// When a running read stops: on cancellation of its turn, or at its
/// deadline, whichever comes first. A read checks it cooperatively.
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

    /// The instant the read must stop by.
    #[must_use]
    pub const fn deadline(&self) -> Instant {
        self.deadline
    }

    /// The turn's cancellation, which a bounded native step observes.
    #[must_use]
    pub const fn cancel(&self) -> &CancellationToken {
        &self.cancel
    }

    /// Whether the read should stop now; cancellation wins over the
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
