//! Initialization failures retain their stage without retaining process inputs.

use std::io;

/// Describes failed native initialization without retaining process inputs.
#[derive(Clone, Copy, Debug, thiserror::Error)]
pub(super) enum Cause {
    #[error("supervisor I/O failed at {0:?} ({1:?})")]
    Io(Stage, io::ErrorKind),
    #[error("supervisor protocol failed ({0:?})")]
    Protocol(Protocol),
    #[error("supervisor parent differs from the engine")]
    Parent,
}

/// Identifies the native initialization operation that failed.
#[derive(Clone, Copy, Debug)]
pub(super) enum Stage {
    Signals,
    Identity,
}

/// Classifies an invalid kernel identity observation.
#[derive(Clone, Copy, Debug)]
pub(super) enum Protocol {
    Identity,
}

impl Cause {
    pub(super) fn io(stage: Stage, error: &io::Error) -> Self {
        Self::Io(stage, error.kind())
    }
}
