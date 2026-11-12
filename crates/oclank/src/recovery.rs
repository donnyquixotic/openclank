//! A plain terminal settles recorded effects without executing or continuing them.

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::process::ExitCode;

use oclank_core::permissions::source_load::question_display;
use oclank_core::record::{Action, GitUpgradeError, ReconcileKind, Verdict};
use oclank_core::redact::Redactor;

use crate::policy_sources::resume::{Failure, Recovered};
use crate::policy_sources::start::{Consent, StartError};

mod credentials;
pub(crate) mod entry;
pub(crate) mod render;
use render::{line, present};

/// Consumes record-only recovery and leaves every unanswered item pending.
pub(crate) fn screen(
    mut recovered: Recovered,
    data: &Path,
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
    for grant in &recovered.recovery().pending_grants {
        line(
            output,
            redactor,
            &format!("An always rule is not saved yet: {}.", grant.error),
        )?;
    }
    if let Some(failure) = recovered.failure() {
        line(output, redactor, &failure.to_string())?;
        if fatal(failure) {
            return Ok(ExitCode::FAILURE);
        }
        if matches!(failure, Failure::Sources(StartError::Refused)) {
            return Ok(ExitCode::from(3));
        }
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
    recovered.complete_boundary(data, redactor, |question| {
        confirm(question, redactor, input, output)
    });
    if let Some(failure) = recovered.failure()
        && fatal(failure)
    {
        line(output, redactor, &failure.to_string())?;
        return Ok(ExitCode::FAILURE);
    }
    if let Some(warning) = recovered.warning() {
        line(output, redactor, &warning.to_string())?;
    }
    let remaining = recovered.recovery().reconcile.len()
        + recovered.recovery().pending_grants.len()
        + usize::from(
            recovered
                .failure()
                .is_some_and(|failure| !matches!(failure, Failure::PendingGrants)),
        );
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

fn confirm(
    question: &crate::policy_sources::load::Question,
    redactor: &Redactor,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> io::Result<Consent> {
    output.write_all(
        question_display(question, redactor)
            .map_err(io::Error::other)?
            .as_bytes(),
    )?;
    line(output, redactor, "Accept this relaxation? [y/N]")?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(
        if answer.trim().eq_ignore_ascii_case("y") || answer.trim().eq_ignore_ascii_case("yes") {
            Consent::Accepted
        } else {
            Consent::Refused
        },
    )
}

const fn fatal(failure: &Failure) -> bool {
    match failure {
        Failure::Record(_) | Failure::Publication(_) => true,
        Failure::Upgrade(error) => match error {
            GitUpgradeError::Mismatch => false,
            GitUpgradeError::Write(_) | GitUpgradeError::Ledger(_) => true,
        },
        Failure::Scope(_)
        | Failure::Sources(_)
        | Failure::PendingGrants
        | Failure::Continuation => false,
    }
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
