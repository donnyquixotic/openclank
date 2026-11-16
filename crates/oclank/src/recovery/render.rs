//! Recorded operations are rendered as screened terminal lines without resolving them.

use oclank_core::permissions::source_load::screened_notice;
use oclank_core::record::{ReconcileEntry, ReconcileKind};
use oclank_core::redact::Redactor;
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
            let command = command(&details, redactor)?;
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

fn command(
    details: &oclank_core::record::ReconcileDetails<'_>,
    redactor: &Redactor,
) -> io::Result<String> {
    if matches!(
        details.operation.call.origin,
        oclank_core::record::Origin::Engine(_)
    ) {
        return Ok("OpenClank internal Git check".into());
    }
    if let Some(source) = details
        .arguments
        .as_ref()
        .and_then(|args| args.get("script"))
        .and_then(serde_json::Value::as_str)
    {
        return Ok(oclank_core::tools::script_source_preview(source, redactor)
            .unwrap_or_else(|| "shell script: [withheld]".into()));
    }
    let Some(words) = details
        .arguments
        .as_ref()
        .and_then(|args| args.get("argv"))
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(value(&details.operation.call.tool, redactor));
    };
    let words = words
        .iter()
        .map(|word| {
            let word = word
                .as_str()
                .ok_or_else(|| io::Error::other("recorded argv contains a non-string"))?;
            serde_json::to_string(&value(word, redactor)).map_err(io::Error::other)
        })
        .collect::<io::Result<Vec<_>>>()?;
    Ok(format!("shell: {}", words.join(" ")))
}

pub(super) fn line(output: &mut impl Write, redactor: &Redactor, text: &str) -> io::Result<()> {
    output.write_all(screened_notice(text, redactor).as_bytes())
}

fn value(text: &str, redactor: &Redactor) -> String {
    let mut text = screened_notice(text, redactor);
    if text.ends_with('\n') {
        text.pop();
    }
    text
}
