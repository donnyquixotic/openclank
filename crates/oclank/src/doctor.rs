//! `oclank doctor`: checks what a session needs, one line per check, and
//! says what is wrong. The exit code is 1 when any check fails.

use std::env;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use oclank_core::provider::{EndpointId, Protocol};
use oclank_providers::catalog::Catalog;
use oclank_providers::openai::Endpoint;

use crate::config::{self, Config, EndpointConfig};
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
    let model_variable = env::var("OCLANK_MODEL").ok();
    let checks = checks(
        paths::config_dir().as_deref(),
        paths::data_dir().as_deref(),
        model_variable.as_deref(),
    );
    let failed = checks.iter().any(|check| check.status == Status::Fail);
    let mut out = io::stdout().lock();
    for check in &checks {
        if writeln!(out, "{check}").is_err() {
            return ExitCode::FAILURE;
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Every check, given where the configuration and the data live and the
/// value of `OCLANK_MODEL`.
fn checks(
    config_dir: Option<&Path>,
    data_dir: Option<&Path>,
    model_variable: Option<&str>,
) -> Vec<Check> {
    let mut checks = configuration(config_dir, model_variable);
    checks.push(match data_dir {
        Some(dir) => Check::new(Status::Ok, "data", dir.display().to_string()),
        None => Check::new(
            Status::Fail,
            "data",
            "no data directory: set OCLANK_DATA_DIR",
        ),
    });
    checks.push(Check::new(
        Status::Note,
        "sandbox",
        "unavailable: this build does not probe the sandbox",
    ));
    checks
}

fn configuration(dir: Option<&Path>, model_variable: Option<&str>) -> Vec<Check> {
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
    let endpoints: Vec<Check> = config
        .endpoints
        .iter()
        .map(|(id, endpoint)| self::endpoint(id, endpoint))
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
    let name = format!("{}/{}", model.endpoint.0, model.model.0);
    let catalog = match Catalog::seed() {
        Ok(catalog) => catalog.with_entries(config.models),
        Err(error) => return fail(error.to_string()),
    };
    let Some(entry) = catalog.entry(&model) else {
        return fail(format!(
            "`{name}` is not in the catalog: add a [[models]] entry for it"
        ));
    };
    match entry.prices {
        Some(prices) => Check::new(
            Status::Ok,
            "model",
            format!(
                "{name}, ${} in and ${} out per million tokens",
                prices.input, prices.output
            ),
        ),
        None if entry.unmetered => Check::new(
            Status::Ok,
            "model",
            format!("{name}, unmetered: its spending is not counted"),
        ),
        None => fail(format!(
            "`{name}` has no price: set `unmetered = true` on its entry to use it unmetered"
        )),
    }
}

/// Whether an endpoint's description is usable by its adapter.
fn endpoint(id: &EndpointId, endpoint: &EndpointConfig) -> Check {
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
    match described.check() {
        Ok(()) => Check::new(Status::Ok, subject, endpoint.base_url.clone()),
        Err(error) => Check::new(Status::Fail, subject, error.to_string()),
    }
}

#[cfg(test)]
mod tests;
