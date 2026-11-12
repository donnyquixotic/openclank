//! Terminal-only selection and recovery run before setup or provider construction.

use std::env;
use std::ffi::OsStr;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use oclank_core::record::{Effects, Layout, SessionId};
use oclank_core::redact::{Redactor, WITHHELD_MESSAGE};

use crate::Streams;
use crate::keys;
use crate::launch::LaunchError;
use crate::paths;
use crate::policy_sources::resume::{self, RecoverError};
use crate::repository;
use crate::store::{FileSystem, selection};

/// A parsed flag selects one root or the newest matching current directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Choice<'a> {
    Resume(&'a OsStr),
    Continue,
}

/// Selection, startup and interaction failures that stop session recovery.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("session recovery needs stdin and stdout to be terminals")]
    Terminal,
    #[error("invalid session id: expected a UUID version 7")]
    InvalidId,
    #[error(transparent)]
    Launch(#[from] LaunchError),
    #[error(transparent)]
    Selection(#[from] selection::Error),
    #[error(transparent)]
    Recovery(#[from] RecoverError),
    #[error("recovery interaction: {0}")]
    Io(#[from] io::Error),
}

/// Registers current credentials before selecting or changing any recorded session.
pub(crate) fn main(choice: Choice<'_>, streams: Streams) -> ExitCode {
    let mut redactor = Redactor::new();
    if !terminal(streams) {
        return failure(&Error::Terminal, &redactor);
    }
    let config = paths::config_dir();
    let keychain = keys::os_keychain();
    if let Err(error) = super::credentials::load(
        config.as_deref(),
        &|name| env::var_os(name),
        keychain.as_ref(),
        &mut redactor,
    ) {
        return failure(&error.into(), &redactor);
    }
    let redactor = Arc::new(redactor);
    let result = (|| {
        let data = paths::data_dir().ok_or(LaunchError::NoDataDir)?;
        let data = std::fs::canonicalize(data).map_err(LaunchError::DataDirectory)?;
        run(
            choice,
            &data,
            &redactor,
            env::current_dir,
            &mut io::stdin().lock(),
            &mut io::stderr().lock(),
        )
    })();
    result.unwrap_or_else(|error| failure(&error, &redactor))
}

const fn terminal(streams: Streams) -> bool {
    streams.input && streams.output
}

/// Recovers the selected root without creating a provider or continuing its conversation.
pub(crate) fn run(
    choice: Choice<'_>,
    data: &Path,
    redactor: &Arc<Redactor>,
    cwd: impl FnOnce() -> io::Result<PathBuf>,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<ExitCode, Error> {
    let effects: Arc<dyn Effects> = Arc::new(FileSystem);
    let layout = match choice {
        Choice::Resume(raw) => {
            let id = raw
                .to_str()
                .ok_or(Error::InvalidId)?
                .parse()
                .map(SessionId)
                .map_err(|_| Error::InvalidId)?;
            // UUIDv7 requires the RFC variant, whose leading bits are 10.
            if id.0.get_version_num() != 7 || id.0.as_bytes()[8] >> 6 != 0b10 {
                return Err(Error::InvalidId);
            }
            Layout::new(data.join("sessions").join(id.to_string()))
        }
        Choice::Continue => {
            let cwd = cwd().map_err(LaunchError::WorkingDir)?;
            if redactor.finds_credential(&cwd.to_string_lossy()) {
                return Err(LaunchError::KeyInPath.into());
            }
            let selected =
                repository::Selection::discover(&cwd, data).map_err(LaunchError::from)?;
            let binding = selected.binding().map_err(LaunchError::from)?;
            if selected
                .credential_in_locators(redactor)
                .map_err(LaunchError::from)?
                || binding
                    .identities()
                    .into_iter()
                    .any(|path| redactor.finds_credential(path))
            {
                return Err(LaunchError::KeyInPath.into());
            }
            selection::latest(effects.as_ref(), data, &binding)?
        }
    };
    let recovered = resume::recover(&effects, redactor, &layout, data, |question| {
        super::confirm(question, redactor, input, output)
    })?;
    Ok(super::screen(recovered, data, redactor, input, output)?)
}

fn failure(error: &Error, redactor: &Redactor) -> ExitCode {
    let unscreenable = matches!(error, Error::Launch(error) if error.unscreenable());
    let message = if unscreenable {
        WITHHELD_MESSAGE.to_owned()
    } else {
        format!("oclank: {error}")
    };
    let _ = super::render::line(&mut io::stderr().lock(), redactor, &message);
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests;
