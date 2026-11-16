//! A plain terminal settles recorded effects without executing or continuing them.

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use oclank_core::record::{Action, ReconcileKind, Verdict};
use oclank_core::redact::Redactor;

mod credentials;
pub(crate) mod entry;
pub(crate) mod render;
pub(crate) mod resumed;
use render::{line, present};
use resumed::Recovered;

/// Consumes record-only recovery and leaves every unanswered item pending.
pub(crate) fn screen(
    mut recovered: Recovered,
    redactor: &Redactor,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> io::Result<ExitCode> {
    let id = recovered.recovery().writer().session();
    line(output, redactor, &format!("Session {id}."))?;
    if recovered.recovery().repaired {
        line(output, redactor, "A torn final record was removed.")?;
    }
    let closed = recovered.recovery().automatic_closures();
    if closed != 0 {
        line(
            output,
            redactor,
            &format!("{closed} interrupted operations were closed; nothing was rerun."),
        )?;
    }
    if let Some(failure) = recovered.failure() {
        line(output, redactor, &failure.to_string())?;
        return Ok(ExitCode::FAILURE);
    }
    while let Some(entry) = recovered.recovery().reconcile.first().cloned() {
        present(recovered.recovery(), &entry, redactor, output)?;
        output.flush()?;
        let mut answer = String::new();
        input.read_line(&mut answer)?;
        let Some(action) = action(entry.kind, answer.chars().next()) else {
            break;
        };
        if let Err(error) = recovered.reconcile(&entry, action) {
            line(output, redactor, &error.to_string())?;
            return Ok(ExitCode::FAILURE);
        }
    }
    let remaining = recovered.recovery().reconcile.len();
    if let Err(error) = recovered.shutdown() {
        line(output, redactor, &error.to_string())?;
        return Ok(ExitCode::FAILURE);
    }
    let (code, message) = if remaining == 0 {
        (ExitCode::SUCCESS, "Nothing needs you. Start a new session to go on; this build does not continue a reopened conversation.".to_owned())
    } else {
        (
            ExitCode::from(3),
            format!("{remaining} items still need you; run oclank --resume {id} again."),
        )
    };
    line(output, redactor, &message)?;
    output.flush()?;
    Ok(code)
}

fn action(kind: ReconcileKind, first: Option<char>) -> Option<Action<'static>> {
    match kind {
        ReconcileKind::UncertainEffect => {
            let verdict = match first {
                Some('d') => Verdict::Done,
                Some('f') => Verdict::Failed,
                _ => return None,
            };
            Some(Action::Verdict {
                verdict,
                note: "",
                stop: None,
            })
        }
        ReconcileKind::Ownership | ReconcileKind::Unreadable => {
            (first == Some('a')).then_some(Action::Acknowledge { note: "" })
        }
        ReconcileKind::Undo => (first == Some('a')).then_some(Action::Abandon),
    }
}

#[cfg(test)]
mod tests;
