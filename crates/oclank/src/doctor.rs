//! `oclank doctor`: checks what a session needs, one line per check, and
//! says what is wrong. The exit code is 1 when any check fails.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use oclank_core::provider::{EndpointId, Protocol};
use oclank_core::redact::Redactor;
use oclank_providers::catalog::Catalog;
use oclank_providers::openai::Endpoint;

use crate::config::{self, Config, ConfigError, EndpointConfig};
use crate::connect::{self, ConnectError};
use crate::keys::{self, KeyStore, Keychain};
use crate::paths;

/// How a check came out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Ok,
    Fail,
    /// Worth knowing, and no failure.
    Note,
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
    let checks = checks(
        paths::config_dir().as_deref(),
        paths::data_dir().as_deref(),
        config::model_variable(),
        keychain.as_ref(),
        &variable,
    );
    let failed = checks.iter().any(|check| check.status == Status::Fail);
    if print(&mut io::stdout().lock(), &checks).is_err() || failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Writes `checks` to `out`, one line each, screened by the redactor's
/// patterns, since a line can quote a URL or a value from the
/// configuration.
fn print(out: &mut impl Write, checks: &[Check]) -> io::Result<()> {
    let redactor = Redactor::new();
    for check in checks {
        writeln!(out, "{}", redactor.redact(&check.to_string()))?;
    }
    Ok(())
}

/// Every check, given where the configuration and the data live, the value
/// of `OCLANK_MODEL`, the keychain, and how variables are looked up.
fn checks(
    config_dir: Option<&Path>,
    data_dir: Option<&Path>,
    model_variable: Result<Option<String>, ConfigError>,
    keychain: &dyn Keychain,
    variable: &dyn Fn(&str) -> Option<OsString>,
) -> Vec<Check> {
    let mut checks = match model_variable {
        Ok(model_variable) => {
            configuration(config_dir, model_variable.as_deref(), keychain, variable)
        }
        Err(error) => vec![Check::new(Status::Fail, "configuration", error.to_string())],
    };
    checks.push(match keychain.unavailable() {
        None => Check::new(Status::Note, "keychain", "available"),
        Some(error) => Check::new(Status::Note, "keychain", error.to_string()),
    });
    checks.push(data(data_dir));
    checks.push(Check::new(
        Status::Note,
        "sandbox",
        "unavailable: this build does not probe the sandbox",
    ));
    checks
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

fn configuration(
    dir: Option<&Path>,
    model_variable: Option<&str>,
    keychain: &dyn Keychain,
    variable: &dyn Fn(&str) -> Option<OsString>,
) -> Vec<Check> {
    let Some(dir) = dir else {
        return vec![Check::new(
            Status::Fail,
            "configuration",
            "no configuration directory: set OCLANK_CONFIG_DIR",
        )];
    };
    let path = dir.join(config::FILE);
    let config = match config::load(dir, model_variable) {
        Ok(Some(config)) => config,
        Ok(None) => {
            let detail = format!("none at {}", path.display());
            return vec![Check::new(Status::Fail, "configuration", detail)];
        }
        Err(error) => return vec![Check::new(Status::Fail, "configuration", error.to_string())],
    };
    let keys = KeyStore::new(keychain, dir, variable);
    let endpoints: Vec<Check> = config
        .endpoints
        .iter()
        .map(|(id, endpoint)| self::endpoint(id, endpoint, &keys))
        .collect();
    let mut checks = vec![
        Check::new(Status::Ok, "configuration", path.display().to_string()),
        model(config),
    ];
    checks.extend(endpoints);
    checks
}

/// Whether the session's model can be used: chosen, in the catalog, and
/// priced or explicitly unmetered.
fn model(config: Config) -> Check {
    let fail = |detail: String| Check::new(Status::Fail, "model", detail);
    let Some(model) = config.model else {
        return fail("none chosen: set `model` in the configuration".to_owned());
    };
    let name = connect::name(&model);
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

/// Whether an endpoint's description is usable by its adapter, and its key
/// can be read and used.
fn endpoint(id: &EndpointId, endpoint: &EndpointConfig, keys: &KeyStore<'_>) -> Check {
    let subject = format!("endpoint {}", id.0);
    if endpoint.protocol == Protocol::AnthropicMessages {
        return Check::new(
            Status::Fail,
            subject,
            "the anthropic_messages protocol is not in this build",
        );
    }
    let described = Endpoint {
        id: id.clone(),
        base_url: endpoint.base_url.clone(),
        credential: None,
        allow_local: endpoint.allow_local,
        dialect: endpoint.dialect,
    };
    if let Err(error) = described.check() {
        return Check::new(Status::Fail, subject, error.to_string());
    }
    let Some(source) = &endpoint.key else {
        return Check::new(
            Status::Ok,
            subject,
            format!("{}, no key", endpoint.base_url),
        );
    };
    match keys.read(id, source) {
        Ok(_) => {
            let place = keys.place(id, source);
            Check::new(
                Status::Ok,
                subject,
                format!("{}, key in {place}", endpoint.base_url),
            )
        }
        Err(error) => Check::new(Status::Fail, subject, error.to_string()),
    }
}

#[cfg(test)]
mod tests;
