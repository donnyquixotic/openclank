//! The outcome an installed edit or write records: applied with what it
//! touched, or how it failed, with the note a result adds when undo is
//! unavailable for the path.

use super::super::{MAX_ERROR_BYTES, error_message};
use super::{CANCELLED, Ran, TIMED_OUT, outcome, stopped};
use crate::record::{
    EditClass, EditOutcome, ErrorClass, ErrorInfo, Op, ToolOutcome, ToolStatus, Touched,
};
use crate::redact::{Redactor, bounded};
use crate::tools::{Change, InstallFailure, Stopped};

/// The outcome of an install, and whether later calls of the output run.
/// An error's message is bounded as every error record's is, since it
/// cannot spill.
pub(super) fn installed_outcome(
    redactor: &Redactor,
    op: Op,
    change: &Change,
    installed: Result<String, InstallFailure>,
    duration_ms: u64,
    undo: Option<&str>,
) -> (ToolOutcome, Ran) {
    let touched = || {
        Some(vec![Touched {
            path: change.path().to_owned(),
            before: change.preimage().map(|preimage| preimage.hash.clone()),
            after: Some(change.after.hash.clone()),
            mode_before: change.preimage().and_then(|preimage| preimage.mode),
            mode_after: Some(change.after.mode),
        }])
    };
    let failed = |class: ErrorClass, message: &str| {
        let message = error_message(redactor, message);
        ToolOutcome {
            status: ToolStatus::Error,
            error: Some(ErrorInfo {
                class,
                message: message.clone(),
            }),
            duration_ms,
            ..outcome(op, message)
        }
    };
    let outcome = match installed {
        Ok(result) => ToolOutcome {
            duration_ms,
            touched: touched(),
            edit: Some(EditOutcome {
                class: EditClass::Applied,
            }),
            ..outcome(
                op,
                match undo {
                    Some(note) => format!("{result} {note}"),
                    None => result,
                },
            )
        },
        Err(InstallFailure::Stale(message)) => ToolOutcome {
            edit: Some(EditOutcome {
                class: EditClass::Stale,
            }),
            ..failed(ErrorClass::Execution, &message)
        },
        Err(InstallFailure::Execution(message)) => failed(ErrorClass::Execution, &message),
        Err(InstallFailure::Io { message, installed }) => {
            let message = match undo {
                // The diagnostic is cut first, so the note always fits.
                Some(note) if installed => {
                    let room = MAX_ERROR_BYTES - note.len() - 1;
                    format!("{} {note}", bounded(&message, room))
                }
                _ => message,
            };
            ToolOutcome {
                touched: if installed { touched() } else { None },
                ..failed(ErrorClass::Io, &message)
            }
        }
        Err(InstallFailure::Stopped(kind, message)) => {
            let message = if message.is_empty() {
                match kind {
                    Stopped::Cancelled => CANCELLED.to_owned(),
                    Stopped::TimedOut => TIMED_OUT.to_owned(),
                }
            } else {
                error_message(redactor, &message)
            };
            return (stopped(op, kind, message, duration_ms), Ran::Stopped);
        }
    };
    (outcome, Ran::Finished)
}
