//! Completion is reported only after the terminal has been restored.

use std::io::{self, Write};

use super::InteractiveError;
use crate::report;
use oclank_core::redact::Redactor;
use oclank_core::session::{RunCompletion, SessionError};

pub(super) fn run(
    ended: Result<RunCompletion, SessionError>,
    shown: io::Result<()>,
    redactor: &Redactor,
    notice: &mut impl Write,
) -> Result<u8, InteractiveError> {
    let completion = match ended {
        Err(SessionError::SupervisorHalt(session)) => {
            let reported =
                notice.write_all(report::needs_reopen_line(session, redactor).as_bytes());
            shown.map_err(InteractiveError::Terminal)?;
            reported.map_err(InteractiveError::Output)?;
            return Ok(report::NEEDS_REOPEN);
        }
        result => result,
    };
    shown.map_err(InteractiveError::Terminal)?;
    match completion.map_err(InteractiveError::Session)? {
        RunCompletion::Completed(_) => Ok(0),
        RunCompletion::NeedsReopen(session) => {
            notice
                .write_all(report::needs_reopen_line(session, redactor).as_bytes())
                .map_err(InteractiveError::Output)?;
            Ok(report::NEEDS_REOPEN)
        }
    }
}

#[cfg(test)]
mod tests;
