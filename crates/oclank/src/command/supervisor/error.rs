//! Native failures retain their stage without retaining process inputs.

use std::io;

use crate::command::transport::TransportError;

/// Describes failed native operations without retaining process inputs.
#[derive(Clone, Copy, Debug, thiserror::Error)]
pub(super) enum Cause {
    #[error("supervisor I/O failed at {0:?} ({1:?})")]
    Io(Stage, io::ErrorKind),
    #[error("supervisor transport failed ({0})")]
    Transport(TransportError),
    #[error("supervisor protocol failed ({0:?})")]
    Protocol(Protocol),
    #[error("supervisor parent differs from the engine")]
    Parent,
    #[error("supervisor timeout cannot be represented")]
    Timeout,
}

/// Identifies the native operation that failed.
#[derive(Clone, Copy, Debug)]
pub(super) enum Stage {
    Signals,
    Identity,
    Pipes,
    Spawn,
    SpecDelivery,
    Launch,
    Report,
    Control,
    Wait,
    Signal,
}

/// Classifies malformed native observations and control frames.
#[derive(Clone, Copy, Debug)]
pub(super) enum Protocol {
    Identity,
    Mapping,
    Launch,
    Control,
}

impl Cause {
    pub(super) fn io(stage: Stage, error: &io::Error) -> Self {
        Self::Io(stage, error.kind())
    }
}
