//! Startup presents screened notices and asks for baseline relaxation before terminal raw mode or records.

use std::io::{self, BufRead, Write};

use crate::policy_sources::start::{Consent, Diagnostic};
use crate::policy_sources::transaction::document::{Relaxation, Restrictions};
use oclank_core::permissions::source_load::{
    diagnostic_display as diagnostic_line, project_relaxation_display, screened_notice as screened,
};
use oclank_core::redact::Redactor;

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
        out.write_all(
            diagnostic_line(item, redactor)
                .map_err(io::Error::other)?
                .as_bytes(),
        )?;
    }
    Ok(())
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
    out.write_all(
        project_relaxation_display(loss, target, redactor)
            .map_err(io::Error::other)?
            .as_bytes(),
    )?;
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

#[cfg(test)]
mod tests;
