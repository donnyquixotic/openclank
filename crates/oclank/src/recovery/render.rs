//! Recorded operations are rendered as screened terminal lines without resolving them.

use oclank_core::record::{ReconcileEntry, ReconcileKind};
use oclank_core::redact::{Redactor, WITHHELD_MESSAGE, presentation_withheld};
use std::io::{self, Write};

const CANNOT_STOP: &str = "OpenClank cannot check or stop it in this build.";

/// Writes the listed entry's evidence and available action without touching its effect.
pub(crate) fn present(
    recovered: &oclank_core::record::ResumedSession,
    entry: &ReconcileEntry,
    redactor: &Redactor,
    output: &mut impl Write,
) -> io::Result<()> {
    match entry.kind {
        ReconcileKind::UncertainEffect | ReconcileKind::Ownership => {
            let details = recovered
                .reconcile_details(entry)
                .ok_or_else(|| io::Error::other("reconciliation details are unavailable"))?;
            let command = command(&details, redactor);
            let uncertain = entry.kind == ReconcileKind::UncertainEffect;
            let label = if uncertain {
                "Interrupted, not rerun"
            } else {
                "May still be running"
            };
            line(output, redactor, &format!("{label}: {command}"))?;
            if uncertain {
                if let Some(intent) = &details.operation.intent {
                    line(
                        output,
                        redactor,
                        &format!("in: {}", value(&intent.cwd, redactor)),
                    )?;
                }
                if let Some(process) = &details.operation.process {
                    line(
                        output,
                        redactor,
                        &format!("Process group {} was started. {CANNOT_STOP}", process.pgid),
                    )?;
                }
                line(output, redactor, "Did it take effect? done, failed or quit")
            } else {
                let group = details
                    .operation
                    .process
                    .as_ref()
                    .map(|process| process.pgid)
                    .or_else(|| details.operation.outcome.as_ref()?.process.as_ref()?.pgid);
                if let Some(group) = group {
                    line(output, redactor, &format!("Process group {group}."))?;
                }
                line(output, redactor, CANNOT_STOP)?;
                line(output, redactor, "acknowledge or quit")
            }
        }
        ReconcileKind::Undo | ReconcileKind::Unreadable => {
            line(
                output,
                redactor,
                &format!(
                    "{:?}: session {}, operation {}.",
                    entry.kind,
                    entry.session,
                    entry
                        .op
                        .map_or_else(|| "unknown".to_owned(), |op| op.0.to_string())
                ),
            )?;
            line(
                output,
                redactor,
                if entry.kind == ReconcileKind::Undo {
                    "abandon or quit"
                } else {
                    "acknowledge or quit"
                },
            )
        }
    }
}

fn command(details: &oclank_core::record::ReconcileDetails<'_>, redactor: &Redactor) -> String {
    let command = details
        .arguments
        .as_ref()
        .and_then(|args| args.get("command"))
        .and_then(serde_json::Value::as_str);
    command.map_or_else(
        || value(&details.operation.call.tool, redactor),
        |command| value(&format!("$ {command}"), redactor),
    )
}

/// Writes `text` as one line, withheld whole when it would show a
/// credential, and with control characters escaped.
pub(super) fn line(output: &mut impl Write, redactor: &Redactor, text: &str) -> io::Result<()> {
    writeln!(output, "{}", value(text, redactor))
}

fn value(text: &str, redactor: &Redactor) -> String {
    let shown = if presentation_withheld(redactor, text) {
        WITHHELD_MESSAGE
    } else {
        text
    };
    shown
        .chars()
        .flat_map(|c| {
            let escaped: Vec<char> = if c.is_control() {
                c.escape_unicode().collect()
            } else {
                vec![c]
            };
            escaped
        })
        .collect()
}
