//! `oclank doctor`: checks what a session needs, one line per check, and
//! says what is wrong. The exit code is 1 when any check fails.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use oclank_core::provider::{EndpointId, ModelRef, Protocol};
use oclank_core::redact::{RedactError, Redactor, WITHHELD_MESSAGE};
use oclank_providers::catalog::Catalog;

use crate::config::{self, Config, ConfigError, EndpointConfig};
use crate::connect::{self, ConnectError};
use crate::keys::{self, KeyStore, Keychain};
use crate::{launch, paths};

/// How a check came out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Ok,
    Fail,
    /// Worth knowing, and no failure.
    Note,
}

/// What doctor found.
enum Report {
    /// The checks, and the redactor that screens them: the patterns, and
    /// every key a check read.
    Checks {
        checks: Vec<Check>,
        redactor: Redactor,
    },
    /// A value read could not be held, so nothing may be printed.
    Unscreenable,
}

impl Report {
    /// The checks made, none when nothing may be printed.
    fn checks(&self) -> &[Check] {
        match self {
            Self::Checks { checks, .. } => checks,
            Self::Unscreenable => &[],
        }
    }
}

/// One line of the report.
#[derive(Debug, PartialEq, Eq)]
struct Check {
    status: Status,
    subject: String,
    detail: String,
}

impl Check {
    fn new(status: Status, subject: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            status,
            subject: subject.into(),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let status = match self.status {
            Status::Ok => "ok",
            Status::Fail => "fail",
            Status::Note => "note",
        };
        write!(f, "{status:<5} {:<20} {}", self.subject, self.detail)
    }
}

/// Runs the checks, prints them, and returns the exit code.
pub(crate) fn main() -> ExitCode {
    let variable = |name: &str| env::var_os(name);
    let keychain = keys::os_keychain();
    let report = checks(
        paths::config_dir().as_deref(),
        paths::data_dir().as_deref(),
        config::model_variable(),
        keychain.as_ref(),
        &variable,
    );
    let report = with_file_tools(report, paths::data_dir().as_deref());
    let failed = matches!(report, Report::Unscreenable)
        || report
            .checks()
            .iter()
            .any(|check| check.status == Status::Fail);
    if print(&mut io::stdout().lock(), &report).is_err() || failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn with_file_tools(mut report: Report, data: Option<&Path>) -> Report {
    if let Report::Checks { checks, redactor } = &mut report {
        checks.push(file_tools(data, redactor));
    }
    report
}

fn file_tools(data: Option<&Path>, redactor: &Redactor) -> Check {
    let Some(data) = data else {
        return Check::new(Status::Note, "file tools", "no data directory");
    };
    let result = env::current_dir()
        .map_err(crate::repository::ScopeError::from)
        .and_then(|cwd| crate::repository::Selection::discover(&cwd, data));
    let selection = match result {
        Ok(selection) => selection,
        Err(error) => return Check::new(Status::Note, "file tools", error.to_string()),
    };
    let screened = selection.binding().map(|binding| {
        binding
            .identities()
            .into_iter()
            .any(|path| redactor.finds_credential(path))
    });
    if !matches!(screened, Ok(false))
        || !matches!(selection.credential_in_locators(redactor), Ok(false))
    {
        return Check::new(
            Status::Note,
            "file tools",
            "session paths cannot be recorded",
        );
    }
    let opened = crate::repository::open(
        &selection,
        data,
        &oclank_core::permissions::SecretExclusions::default(),
    );
    match opened.unavailable {
        Some(reason) => Check::new(
            Status::Note,
            "file tools",
            format!("off: {}", reason.notice(redactor)),
        ),
        None => Check::new(Status::Ok, "file tools", "available"),
    }
}

/// Writes the report's checks to `out`, one line each, screened by its
/// redactor, since a line can quote a URL or a value from the
/// configuration, and any of those can hold a key.
fn print(out: &mut impl Write, report: &Report) -> io::Result<()> {
    let Report::Checks { checks, redactor } = report else {
        return writeln!(out, "{WITHHELD_MESSAGE}");
    };
    for check in checks {
        out.write_all(redactor.screen_line(&check.to_string()).as_bytes())?;
    }
    Ok(())
}

/// Every check, given where the configuration and the data live, the value
/// of `OCLANK_MODEL`, the keychain, and how variables are looked up.
fn checks(
    config_dir: Option<&Path>,
    data_dir: Option<&Path>,
    model_variable: Result<Option<ModelRef>, ConfigError>,
    keychain: &dyn Keychain,
    variable: &dyn Fn(&str) -> Option<OsString>,
) -> Report {
    let mut redactor = Redactor::new();
    let configured = match model_variable {
        Ok(model_variable) => configuration(
            config_dir,
            model_variable,
            &KeyReader { keychain, variable },
            &mut redactor,
        ),
        Err(error) => Ok(vec![Check::new(
            Status::Fail,
            "configuration",
            error.to_string(),
        )]),
    };
    let Ok(mut checks) = configured else {
        return Report::Unscreenable;
    };
    checks.push(match keychain.unavailable() {
        None => Check::new(Status::Note, "keychain", "available"),
        Some(error) => Check::new(Status::Note, "keychain", error.to_string()),
    });
    checks.push(data(data_dir));
    checks.push(Check::new(
        Status::Note,
        "sandbox",
        format!("unavailable: {}", launch::NO_SANDBOX_PROBE),
    ));
    Report::Checks { checks, redactor }
}

/// Whether sessions can be kept in `dir`: a directory, or nothing yet,
/// since the first session creates it.
fn data(dir: Option<&Path>) -> Check {
    let Some(dir) = dir else {
        return Check::new(
            Status::Fail,
            "data",
            "no data directory: set OCLANK_DATA_DIR",
        );
    };
    let shown = dir.display();
    match fs::metadata(dir) {
        Ok(metadata) if metadata.is_dir() => Check::new(Status::Ok, "data", shown.to_string()),
        Ok(_) => Check::new(Status::Fail, "data", format!("{shown} is not a directory")),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            creatable(dir)
        }
        Err(error) => Check::new(Status::Fail, "data", format!("{shown}: {error}")),
    }
}

/// Whether the first session can create `dir`: its nearest existing
/// ancestor is a directory. Windows reports a path below a file as missing
/// rather than as below a file, so the ancestors are looked at whichever
/// was reported.
fn creatable(dir: &Path) -> Check {
    let blocker = dir
        .ancestors()
        .skip(1)
        .find_map(|ancestor| fs::metadata(ancestor).ok().map(|found| (ancestor, found)))
        .filter(|(_, found)| !found.is_dir());
    match blocker {
        Some((ancestor, _)) => Check::new(
            Status::Fail,
            "data",
            format!("{} is not a directory", ancestor.display()),
        ),
        None => Check::new(
            Status::Ok,
            "data",
            format!("{}, created by the first session", dir.display()),
        ),
    }
}

/// Where the checks read keys from.
struct KeyReader<'a> {
    keychain: &'a dyn Keychain,
    variable: &'a dyn Fn(&str) -> Option<OsString>,
}

fn configuration(
    dir: Option<&Path>,
    model_variable: Option<ModelRef>,
    reader: &KeyReader<'_>,
    redactor: &mut Redactor,
) -> Result<Vec<Check>, RedactError> {
    let Some(dir) = dir else {
        return Ok(vec![Check::new(
            Status::Fail,
            "configuration",
            "no configuration directory: set OCLANK_CONFIG_DIR",
        )]);
    };
    let path = dir.join(config::FILE);
    let config = match config::load(dir, model_variable) {
        Ok(Some(config)) => config,
        Ok(None) => {
            let detail = format!("none at {}", path.display());
            return Ok(vec![Check::new(Status::Fail, "configuration", detail)]);
        }
        Err(error) => {
            let detail = error.to_string();
            return Ok(vec![Check::new(Status::Fail, "configuration", detail)]);
        }
    };
    let keys = KeyStore::new(reader.keychain, dir, reader.variable);
    let endpoints = config
        .endpoints
        .iter()
        .map(|(id, endpoint)| self::endpoint(id, endpoint, &keys, redactor))
        .collect::<Result<Vec<_>, _>>()?;
    let mut checks = vec![
        Check::new(Status::Ok, "configuration", path.display().to_string()),
        model(config),
    ];
    checks.extend(endpoints);
    Ok(checks)
}

/// Whether the session's model can be used: chosen, in the catalog, and
/// priced or explicitly unmetered.
fn model(config: Config) -> Check {
    let fail = |detail: String| Check::new(Status::Fail, "model", detail);
    let Some(model) = config.model else {
        return fail("none chosen: set `model` in the configuration".to_owned());
    };
    let name = model.to_string();
    if connect::is_echo(&model) {
        return match connect::echo(&model) {
            Ok(_) => Check::new(
                Status::Ok,
                "model",
                format!("{name}, built in, offline and free"),
            ),
            Err(error) => fail(error.to_string()),
        };
    }
    let catalog = match Catalog::seed() {
        Ok(catalog) => catalog.with_entries(config.models),
        Err(error) => return fail(error.to_string()),
    };
    let Some(entry) = catalog.entry(&model) else {
        return fail(ConnectError::NotInCatalog(name).to_string());
    };
    match (connect::prices(entry), entry.prices) {
        (Some(prices), Some(_)) => Check::new(
            Status::Ok,
            "model",
            format!(
                "{name}, ${} in and ${} out per million tokens",
                prices.input, prices.output
            ),
        ),
        (Some(_), None) => Check::new(
            Status::Ok,
            "model",
            format!("{name}, unmetered: its spending is not counted"),
        ),
        (None, _) => fail(ConnectError::Unpriced(name).to_string()),
    }
}

/// Whether an endpoint's key can be read and used, and its description by
/// its adapter. The key, or each spelling of a value refused as one, joins
/// `redactor` first, so that it is withheld from whatever any line quotes;
/// the error is a value that could not be held, which stops the report.
fn endpoint(
    id: &EndpointId,
    endpoint: &EndpointConfig,
    keys: &KeyStore<'_>,
    redactor: &mut Redactor,
) -> Result<Check, RedactError> {
    let subject = format!("endpoint {id}");
    let key = match &endpoint.key {
        Some(source) => match keys.read(id, source) {
            Ok(key) => {
                key.register(redactor)?;
                format!("key in {}", keys.place(id, source))
            }
            Err(error) => {
                error.withhold_value(redactor)?;
                return Ok(Check::new(Status::Fail, subject, error.to_string()));
            }
        },
        None => "no key".to_owned(),
    };
    if endpoint.protocol == Protocol::AnthropicMessages {
        return Ok(Check::new(
            Status::Fail,
            subject,
            "the anthropic_messages protocol is not in this build",
        ));
    }
    let described = endpoint.endpoint(id.clone(), None);
    Ok(match described.check() {
        Ok(()) => Check::new(Status::Ok, subject, format!("{}, {key}", endpoint.base_url)),
        Err(error) => Check::new(Status::Fail, subject, error.to_string()),
    })
}

#[cfg(test)]
mod tests;
