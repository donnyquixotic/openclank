//! Needs-reopen completion reports before interruption handling or a blocked stdin join.

use std::io::{self, Write};
use std::thread;

use super::{BUDGET, CANCELLED, ERROR, ExecError, Output};
use crate::report;
use oclank_core::record::TurnEnd;
use oclank_core::redact::Redactor;
use oclank_core::session::{RunCompletion, SessionError};

pub(super) fn run(
    completion: Result<RunCompletion, SessionError>,
    interrupted: bool,
    reader: Option<thread::JoinHandle<io::Result<()>>>,
    output: &Output,
    redactor: &Redactor,
    notice: &mut impl Write,
) -> Result<u8, ExecError> {
    let last = match completion {
        Ok(RunCompletion::NeedsReopen(session)) | Err(SessionError::SupervisorHalt(session)) => {
            let failure = output.first_failure();
            let reported =
                notice.write_all(report::needs_reopen_line(session, redactor).as_bytes());
            if let Some(error) = failure {
                return Err(ExecError::Output(error));
            }
            reported.map_err(ExecError::Output)?;
            return Ok(report::NEEDS_REOPEN);
        }
        Ok(RunCompletion::Completed(last)) => last,
        Err(error) => return Err(ExecError::Session(error)),
    };
    if interrupted {
        return Ok(CANCELLED);
    }
    if let Some(reader) = reader {
        reader
            .join()
            .map_err(|_| ExecError::Stdin(io::Error::other("the reader stopped")))?
            .map_err(ExecError::Stdin)?;
    }
    if let Some(error) = output.first_failure() {
        return Err(ExecError::Output(error));
    }
    match last {
        Some(TurnEnd::Completed) => Ok(0),
        Some(TurnEnd::Budget) => Ok(BUDGET),
        Some(TurnEnd::Cancelled) => Ok(CANCELLED),
        Some(TurnEnd::Error | TurnEnd::MaxSteps | TurnEnd::Interrupted) => Ok(ERROR),
        None => Err(ExecError::NoPrompt),
    }
}

#[cfg(test)]
mod tests;
