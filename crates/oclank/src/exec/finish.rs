//! The exit code of a headless run: a session failure comes first, then an
//! interrupt, then a failure to read standard input or write the output,
//! and then how the last turn ended.

use std::io;
use std::thread;

use super::{BUDGET, CANCELLED, ERROR, ExecError, Output};
use oclank_core::record::TurnEnd;
use oclank_core::session::SessionError;

pub(super) fn run(
    completion: Result<Option<TurnEnd>, SessionError>,
    interrupted: bool,
    reader: Option<thread::JoinHandle<io::Result<()>>>,
    output: &Output,
) -> Result<u8, ExecError> {
    let last = completion.map_err(ExecError::Session)?;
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
