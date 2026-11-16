//! The outcome a saved edit or write records: applied with what it touched,
//! or the error that left the file unchanged, with the note a result adds
//! when undo is unavailable for the path.

use std::io;

use super::super::error_message;
use super::outcome as plain;
use crate::record::{
    EditClass, EditOutcome, ErrorClass, ErrorInfo, Op, ToolOutcome, ToolStatus, Touched,
};
use crate::redact::Redactor;
use crate::tools::Change;

/// The outcome of saving `change`. An error's message is bounded as every
/// error record's is, since it cannot spill.
pub(super) fn saved_outcome(
    redactor: &Redactor,
    op: Op,
    change: &Change,
    saved: io::Result<String>,
    duration_ms: u64,
    undo: Option<&str>,
) -> ToolOutcome {
    match saved {
        Ok(result) => ToolOutcome {
            duration_ms,
            touched: Some(vec![Touched {
                path: change.recorded().to_owned(),
                before: change.preimage().map(|preimage| preimage.hash),
                after: Some(change.after().hash),
                mode_before: None,
                mode_after: None,
            }]),
            edit: Some(EditOutcome {
                class: EditClass::Applied,
            }),
            ..plain(
                op,
                match undo {
                    Some(note) => format!("{result} {note}"),
                    None => result,
                },
            )
        },
        Err(error) => {
            let message = error_message(
                redactor,
                &format!(
                    "Could not write {}: {}; the file is unchanged.",
                    change.path(),
                    error.kind()
                ),
            );
            ToolOutcome {
                status: ToolStatus::Error,
                error: Some(ErrorInfo {
                    class: ErrorClass::Io,
                    message: message.clone(),
                }),
                duration_ms,
                ..plain(op, message)
            }
        }
    }
}
