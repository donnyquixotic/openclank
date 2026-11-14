//! An unreaped supervisor leaves its command unsettled and stops the session after a synced error.

use std::fmt;
use std::io::ErrorKind;

use super::admit::Ran;
use super::{Session, SessionError, error_message};
use crate::record::{EngineError, Op, RecordBody};

/// The bounded cause permitted in the supervisor diagnostic.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(
    not(any(test, feature = "test-support")),
    expect(dead_code, reason = "The process backend is not connected to sessions")
)]
pub(super) enum Cause {
    Wait(ErrorKind),
    NoExitAfterKill,
}

impl fmt::Display for Cause {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wait(kind) => write!(formatter, "{kind:?}"),
            Self::NoExitAfterKill => formatter.write_str("no exit after the kill"),
        }
    }
}

impl Session {
    /// Stops on an unreaped supervisor; the caller must have an open root command intent.
    ///
    /// Always returns the append/sync failure or, after the error is durable,
    /// `SupervisorHalt`; the caller propagates it without further session work.
    #[cfg_attr(
        not(any(test, feature = "test-support")),
        expect(dead_code, reason = "The process backend is not connected to sessions")
    )]
    pub(super) fn halt_supervisor(&mut self, op: Op, cause: Cause) -> Result<Ran, SessionError> {
        let session = self.writer.session();
        let message = error_message(
            &self.redactor,
            &format!(
                "OpenClank could not confirm that this command's supervisor stopped: {cause}. The command is not settled and this session stops here. Run oclank --resume {session} to settle it."
            ),
        );
        self.append(RecordBody::Error(EngineError {
            class: "supervisor".into(),
            message,
            op: Some(op),
        }))?;
        self.writer.sync_pending()?;
        Err(SessionError::SupervisorHalt(session))
    }
}
