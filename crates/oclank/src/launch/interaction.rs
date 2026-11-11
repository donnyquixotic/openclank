//! Startup presents screened notices and asks for baseline relaxation before terminal raw mode or records.

use std::io::{self, BufRead, Write};

use crate::policy_sources::start::{Consent, Diagnostic};
use crate::policy_sources::transaction::document::{Relaxation, Restrictions};
use oclank_core::redact::{Redactor, WITHHELD_MESSAGE, presentation_withheld};

/// Headless startup never consumes input as an acknowledgement.
#[derive(Clone, Copy)]
pub(crate) enum Interaction {
    Terminal,
    Headless,
}

impl Interaction {
    pub(super) fn confirm(
        self,
        loss: &Relaxation,
        target: &Restrictions,
        redactor: &Redactor,
    ) -> io::Result<Consent> {
        confirm(
            self,
            &mut io::stdin().lock(),
            &mut io::stderr().lock(),
            loss,
            target,
            redactor,
        )
    }
}

pub(super) fn diagnostics(items: &[Diagnostic], redactor: &Redactor) -> io::Result<()> {
    let mut out = io::stderr().lock();
    for item in items {
        out.write_all(diagnostic_line(item, redactor)?.as_bytes())?;
    }
    Ok(())
}

fn diagnostic_line(item: &Diagnostic, redactor: &Redactor) -> io::Result<String> {
    Ok(match item {
        Diagnostic::IgnoredProjectKey(key) => {
            let key = if presentation_withheld(redactor, key) {
                WITHHELD_MESSAGE
            } else {
                key
            };
            let quoted = serde_json::to_string(key).map_err(io::Error::other)?;
            let line = screened(
                &format!("Ignored Project authority key: {quoted}"),
                redactor,
            );
            if line.len() > 256 {
                screened(
                    "Ignored Project authority key: [name exceeds display bound]",
                    redactor,
                )
            } else {
                line
            }
        }
        Diagnostic::Inactive { kind, location } => screened(
            &format!(
                "Inactive {kind:?} {:?}[{}]: executable is absent",
                location.field, location.index
            ),
            redactor,
        ),
    })
}

pub(super) fn notice(text: &str, redactor: &Redactor) -> io::Result<()> {
    io::stderr()
        .lock()
        .write_all(screened(text, redactor).as_bytes())
}

fn confirm(
    interaction: Interaction,
    input: &mut impl BufRead,
    out: &mut impl Write,
    loss: &Relaxation,
    target: &Restrictions,
    redactor: &Redactor,
) -> io::Result<Consent> {
    out.write_all(screened("Project restrictions would be removed:", redactor).as_bytes())?;
    for rule in &loss.deny {
        let rule = serde_json::to_string(rule).map_err(io::Error::other)?;
        out.write_all(screened(&format!("Deny rule: {rule}"), redactor).as_bytes())?;
    }
    for path in &loss.protected_paths {
        let path = serde_json::to_string(path).map_err(io::Error::other)?;
        out.write_all(screened(&format!("Protected path: {path}"), redactor).as_bytes())?;
    }
    if let Some(previous) = loss.max_mode {
        out.write_all(
            screened(
                &format!(
                    "Permission cap: {} -> {}",
                    mode_name(previous),
                    mode_name(target.max_mode)
                ),
                redactor,
            )
            .as_bytes(),
        )?;
    }
    if matches!(interaction, Interaction::Headless) {
        return Ok(Consent::Headless);
    }
    out.write_all(screened("Accept this relaxation? [y/N]", redactor).as_bytes())?;
    out.flush()?;
    let mut line = String::new();
    if input.read_line(&mut line)? != 0
        && (line.trim().eq_ignore_ascii_case("y") || line.trim().eq_ignore_ascii_case("yes"))
    {
        Ok(Consent::Accepted)
    } else {
        Ok(Consent::Refused)
    }
}

const fn mode_name(mode: oclank_core::record::PermissionMode) -> &'static str {
    use oclank_core::record::PermissionMode;
    match mode {
        PermissionMode::ReadOnly => "read-only",
        PermissionMode::Ask => "ask",
        PermissionMode::AutoEdit => "auto-edit",
        PermissionMode::FullAuto => "full-auto",
    }
}

fn screened(text: &str, redactor: &Redactor) -> String {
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

#[cfg(test)]
mod tests;
