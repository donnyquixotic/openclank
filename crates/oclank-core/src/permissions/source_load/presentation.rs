//! Permission comparisons are rendered for the user only, screening raw values before quoting and terminal escaping. Complete targets remain visible beside losses without retaining source bytes.

use serde_json::Value;

use super::{Activity, Diagnostic, Question, Relaxation, Restrictions};
use crate::record::{PermissionMode, Rule};
use crate::redact::{Redactor, WITHHELD_MESSAGE, presentation_withheld};

/// Renders losses and the complete Project target for an acknowledgement.
///
/// # Errors
///
/// Returns a JSON encoding failure for a rule or path.
pub fn project_relaxation_display(
    loss: &Relaxation,
    target: &Restrictions,
    redactor: &Redactor,
) -> Result<String, serde_json::Error> {
    restrictions("Project", loss, target, redactor)
}

/// Renders the independent current-policy and Project comparisons, including user exclusions.
///
/// # Errors
///
/// Returns a JSON encoding failure for a rule, path or exclusion pattern.
pub fn question_display(
    question: &Question,
    redactor: &Redactor,
) -> Result<String, serde_json::Error> {
    let mut text = restrictions(
        "Current",
        &question.current.restrictions.loss,
        &question.current.restrictions.target,
        redactor,
    )?;
    if question.exclusions_acknowledged {
        text.push_str(&screened_notice(
            "These exclusion removals were accepted earlier and still await completion.",
            redactor,
        ));
    }
    text.push_str(&screened_notice("Removed exclusion patterns:", redactor));
    for pattern in question.current.removed.as_slice() {
        text.push_str(&screened_notice(
            &format!("Excluded path: {}", quoted(pattern.as_str(), redactor)?),
            redactor,
        ));
    }
    text.push_str(&screened_notice(
        "Complete source exclusion target:",
        redactor,
    ));
    if question.current.target.as_slice().is_empty() {
        text.push_str(&screened_notice(
            "No configured exclusion patterns.",
            redactor,
        ));
    }
    for pattern in question.current.target.as_slice() {
        text.push_str(&screened_notice(
            &format!("Excluded path: {}", quoted(pattern.as_str(), redactor)?),
            redactor,
        ));
    }
    text.push_str(&screened_notice(
        "Built-in exclusions still apply.",
        redactor,
    ));
    if question.activity == Activity::Active && !question.current.removed.as_slice().is_empty() {
        text.push_str(&screened_notice(
            "Accepted removals take effect after the current turn and its work settle.",
            redactor,
        ));
    }
    text.push_str(&restrictions(
        "Project",
        &question.project.loss,
        &question.project.target,
        redactor,
    )?);
    Ok(text)
}

/// Renders a bounded diagnostic, withholding raw credential-bearing keys before quoting.
///
/// # Errors
///
/// Returns a JSON encoding failure for an ignored key.
pub fn diagnostic_display(
    item: &Diagnostic,
    redactor: &Redactor,
) -> Result<String, serde_json::Error> {
    Ok(match item {
        Diagnostic::IgnoredProjectKey(key) => {
            let quoted = quoted(key, redactor)?;
            let line = screened_notice(
                &format!("Ignored Project authority key: {quoted}"),
                redactor,
            );
            if line.len() > 256 {
                screened_notice(
                    "Ignored Project authority key: [name exceeds display bound]",
                    redactor,
                )
            } else {
                line
            }
        }
        Diagnostic::Inactive { kind, location } => screened_notice(
            &format!(
                "Inactive {kind:?} {:?}[{}]: executable is absent",
                location.field, location.index
            ),
            redactor,
        ),
    })
}

/// Screens raw text, escapes terminal controls, then screens the resulting line again.
#[must_use]
pub fn screened_notice(text: &str, redactor: &Redactor) -> String {
    let line = if presentation_withheld(redactor, text) {
        WITHHELD_MESSAGE
    } else {
        text
    };
    let mut escaped = String::with_capacity(line.len());
    for character in line.chars() {
        if character.is_control() {
            escaped.extend(character.escape_unicode());
        } else {
            escaped.push(character);
        }
    }
    redactor.screen_line(&escaped)
}

/// Keeps losses and their complete target together in one rendered comparison.
fn restrictions(
    label: &str,
    loss: &Relaxation,
    target: &Restrictions,
    redactor: &Redactor,
) -> Result<String, serde_json::Error> {
    let heading = if loss.is_empty() {
        format!("No {label} deny, protected-path or cap losses.")
    } else {
        format!("{label} restrictions would be removed:")
    };
    let mut text = screened_notice(&heading, redactor);
    for item in &loss.deny {
        text.push_str(&screened_notice(
            &format!("Deny rule: {}", rule(item, redactor)?),
            redactor,
        ));
    }
    for path in &loss.protected_paths {
        text.push_str(&screened_notice(
            &format!("Protected path: {}", quoted(path, redactor)?),
            redactor,
        ));
    }
    if let Some(previous) = loss.max_mode {
        text.push_str(&screened_notice(
            &format!(
                "Permission cap: {} -> {}",
                mode_name(previous),
                mode_name(target.max_mode)
            ),
            redactor,
        ));
    }
    text.push_str(&screened_notice(
        &format!("Complete {label} target restrictions:"),
        redactor,
    ));
    text.push_str(&screened_notice(
        &format!("Target permission cap: {}", mode_name(target.max_mode)),
        redactor,
    ));
    if target.deny.is_empty() {
        text.push_str(&screened_notice("No target deny rules.", redactor));
    }
    for item in &target.deny {
        text.push_str(&screened_notice(
            &format!("Target deny rule: {}", rule(item, redactor)?),
            redactor,
        ));
    }
    if target.protected_paths.is_empty() {
        text.push_str(&screened_notice("No target protected paths.", redactor));
    }
    for path in &target.protected_paths {
        text.push_str(&screened_notice(
            &format!("Target protected path: {}", quoted(path, redactor)?),
            redactor,
        ));
    }
    Ok(text)
}

/// Withholds before JSON encoding can change a known credential's spelling.
fn quoted(text: &str, redactor: &Redactor) -> Result<String, serde_json::Error> {
    serde_json::to_string(if presentation_withheld(redactor, text) {
        WITHHELD_MESSAGE
    } else {
        text
    })
}

/// Screens raw keys and values, including historical nested rule metadata.
fn rule(rule: &Rule, redactor: &Redactor) -> Result<String, serde_json::Error> {
    if rule
        .0
        .iter()
        .any(|(key, value)| presentation_withheld(redactor, key) || sensitive(value, redactor))
    {
        serde_json::to_string(WITHHELD_MESSAGE)
    } else {
        serde_json::to_string(rule)
    }
}

/// Checks strings without first serializing their surrounding value.
fn sensitive(value: &Value, redactor: &Redactor) -> bool {
    match value {
        Value::String(text) => presentation_withheld(redactor, text),
        Value::Array(items) => items.iter().any(|item| sensitive(item, redactor)),
        Value::Object(items) => items
            .iter()
            .any(|(key, item)| presentation_withheld(redactor, key) || sensitive(item, redactor)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// Uses the command-line spellings for both native and terminal prompts.
const fn mode_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::ReadOnly => "read-only",
        PermissionMode::Ask => "ask",
        PermissionMode::AutoEdit => "auto-edit",
        PermissionMode::FullAuto => "full-auto",
    }
}
