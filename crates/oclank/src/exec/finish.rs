//! The exit code of a headless run: a session failure comes first, then an
//! interrupt, then a failure to write the output, and then how the last
//! turn ended, where a refused approval tells a task that needed one from
//! one that finished.

use super::{BUDGET, CANCELLED, ERROR, ExecError, Output, REFUSED};
use oclank_core::record::TurnEnd;
use oclank_core::session::SessionError;

pub(super) fn run(
    completion: Result<Option<TurnEnd>, SessionError>,
    interrupted: bool,
    output: &Output,
) -> Result<u8, ExecError> {
    let last = completion.map_err(ExecError::Session)?;
    if interrupted {
        return Ok(CANCELLED);
    }
    if let Some(error) = output.first_failure() {
        return Err(ExecError::Output(error));
    }
    match last {
        Some(TurnEnd::Completed) if output.refused() => Ok(REFUSED),
        Some(TurnEnd::Completed) => Ok(0),
        Some(TurnEnd::Budget) => Ok(BUDGET),
        Some(TurnEnd::Cancelled) => Ok(CANCELLED),
        Some(TurnEnd::Error | TurnEnd::MaxSteps | TurnEnd::Interrupted) => Ok(ERROR),
        None => Err(ExecError::NoPrompt),
    }
}

#[cfg(test)]
mod tests;
