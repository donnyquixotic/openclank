//! The exit code of a headless run: a session failure comes first, then the
//! signal that stopped it, then a failure to write the output, and then how
//! the last turn ended, so a run that completed exits 0 even after a
//! refusal.

use super::{CANCELLED, ERROR, ExecError, GoalRun, Output};
use std::io::{self, Write as _};

use openclank_core::record::{GoalStop, TurnEnd};
use openclank_core::session::SessionError;

pub(super) fn run(
    completion: Result<Option<TurnEnd>, SessionError>,
    signalled: Option<u8>,
    output: &Output,
) -> Result<u8, ExecError> {
    let last = completion.map_err(ExecError::Session)?;
    if let Some(code) = signalled {
        return Ok(code);
    }
    if let Some(error) = output.first_failure() {
        return Err(ExecError::Output(error));
    }
    // A goal's run ends as its goal did: met, or anything else.
    let why = match output.goal_run() {
        GoalRun::NotSet => None,
        GoalRun::Stopped(GoalStop::Met) => return Ok(0),
        // Its line, with the command to go on, is said already.
        GoalRun::Stopped(GoalStop::Limit { .. }) => return Ok(ERROR),
        GoalRun::Stopped(why) => Some(why.to_string()),
        GoalRun::Running => Some("it never ended".to_owned()),
    };
    if let Some(why) = why {
        // Best effort: the records hold it too.
        let _ = writeln!(io::stderr().lock(), "openclank: the goal wasn't met: {why}");
        return Ok(ERROR);
    }
    match last {
        Some(TurnEnd::Completed) => Ok(0),
        Some(TurnEnd::Cancelled) => Ok(CANCELLED),
        Some(TurnEnd::Error | TurnEnd::Interrupted) => Ok(ERROR),
        None => Err(ExecError::NoPrompt),
    }
}

#[cfg(test)]
mod tests;
