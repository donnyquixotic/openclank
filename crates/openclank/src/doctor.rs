//! `openclank doctor`: checks what a session needs, one line per check, and
//! says what is wrong, a last line naming each check that failed. Each configured endpoint is asked for its list of
//! models, without its key, to see that something answers there. The exit
//! code is 1 when any check fails.

use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::iter;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use openclank_core::provider::{EndpointId, ModelRef, Protocol};
use openclank_core::redact::{RedactError, Redactor};
use openclank_core::workspace::Workspace;
use openclank_providers::ProxyError;
use openclank_providers::http::Unreached;
use openclank_tui::McpStart;
use url::{Position, Url};

use crate::config::{self, Config, ConfigError, EndpointConfig, check_endpoint};
use crate::connect;
use crate::keys::{self, KeyStore, Keychain};
use crate::{launch, models, paths};

/// The longest an endpoint has to answer.
const REACH_DEADLINE: Duration = Duration::from_secs(3);

/// How a check came out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Ok,
    Fail,
    /// Worth knowing, such as something missing that a session can do
    /// without, and no failure.
    Note,
}

/// What doctor found: the checks, and the redactor that holds every key a
/// check read.
struct Report {
    checks: Vec<Check>,
    redactor: Redactor,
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

    /// `ok` with what works, or a note with why it doesn't.
    fn ok_or_note(subject: &str, found: Result<String, String>) -> Self {
        match found {
            Ok(works) => Self::new(Status::Ok, subject, works),
            Err(why) => Self::new(Status::Note, subject, why),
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
    let dir = paths::config_dir();
    let report = with_hooks(with_mcp_servers(report(), dir.as_deref()), dir.as_deref());
    let failed = report
        .checks
        .iter()
        .any(|check| check.status == Status::Fail);
    if print(&mut io::stdout().lock(), &report).is_err() || failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Why an endpoint wasn't reached.
#[derive(Debug, thiserror::Error)]
enum ReachError {
    #[error(transparent)]
    Proxy(#[from] ProxyError),
    #[error(transparent)]
    Runtime(#[from] io::Error),
    #[error(transparent)]
    Unreached(#[from] Unreached),
}

/// Whether the endpoint at `base_url`, which speaks `protocol`, answers
/// through the configured proxy; why not when it doesn't.
fn reach(protocol: Protocol, base_url: &str) -> Result<(), ReachError> {
    let proxy = connect::proxy()?;
    let runtime = launch::runtime()?;
    let asked = openclank_providers::http::reach(protocol, base_url, &proxy, REACH_DEADLINE);
    let reached = runtime.block_on(asked);
    // A name lookup runs on a blocking thread that outlives the deadline;
    // dropping the runtime would wait for it.
    runtime.shutdown_background();
    Ok(reached?)
}

/// What starts the report a session's `/doctor` shows, on a thread of its
/// own, and gives back where its lines arrive, redacted. The MCP servers'
/// lines say what the session's start found of them, `mcp`: starting them
/// again would run a second copy of each.
pub(crate) fn in_session(mcp: Vec<(String, McpStart)>) -> impl Fn() -> Receiver<Vec<String>> {
    let mcp = Arc::new(mcp);
    move || {
        let (sender, lines) = mpsc::channel();
        let mcp = Arc::clone(&mcp);
        thread::spawn(move || {
            let dir = paths::config_dir();
            // The session may have ended, and no one waits for the lines.
            let _ = sender.send(session_lines(report(), &mcp, dir.as_deref()));
        });
        lines
    }
}

/// Every check but the MCP servers' and the hooks'.
fn report() -> Report {
    let variable = |name: &str| env::var_os(name);
    let keychain = keys::os_keychain();
    let report = checks(
        paths::config_dir().as_deref(),
        paths::data_dir().as_deref(),
        config::model_variable(),
        keychain.as_ref(),
        &variable,
        &reach,
    );
    let mut report = with_file_tools(report);
    report.checks.push(Check::ok_or_note(
        "clipboard",
        openclank_tui::clipboard_status(),
    ));
    report
}

/// `report`'s lines, redacted, with a line for each MCP server as `mcp`
/// says the session's start found it, then the hooks' in `dir`.
fn session_lines(
    mut report: Report,
    mcp: &[(String, McpStart)],
    dir: Option<&Path>,
) -> Vec<String> {
    let started = mcp.iter().map(|(name, start)| {
        let subject = format!("mcp {name}");
        match start {
            McpStart::Started(1) => Check::new(Status::Ok, subject, "started, 1 tool"),
            McpStart::Started(tools) => {
                Check::new(Status::Ok, subject, format!("started, {tools} tools"))
            }
            McpStart::NotHere => {
                Check::new(Status::Ok, subject, "not started here: outside its folders")
            }
            McpStart::Failed(why) => Check::new(Status::Fail, subject, why.as_str()),
        }
    });
    report.checks.extend(started);
    lines(&with_hooks(report, dir))
}

/// `report` with a line for each hook the configuration in `dir` names,
/// and a note for each this build doesn't run.
fn with_hooks(mut report: Report, dir: Option<&Path>) -> Report {
    let Some(config) = dir.and_then(|dir| config::load(dir, None).ok().flatten()) else {
        return report;
    };
    let hooks = &config.hooks;
    let listed = [
        ("PreToolUse", &hooks.pre_tool_use),
        ("PostToolUse", &hooks.post_tool_use),
        ("Stop", &hooks.stop),
    ];
    for (event, hooks) in listed {
        for hook in hooks {
            let matcher = hook
                .matcher
                .as_ref()
                .map_or_else(String::new, |matcher| format!(" for {}", matcher.as_str()));
            let detail = format!("`{}`{matcher}", hook.command);
            report
                .checks
                .push(Check::new(Status::Ok, format!("hook {event}"), detail));
        }
    }
    for unsupported in &config.hooks_unsupported {
        let detail = format!("{unsupported} isn't run by this build");
        report
            .checks
            .push(Check::new(Status::Note, "hook".to_owned(), detail));
    }
    report
}

/// `report` with a line for each MCP server the configuration in `dir`
/// names, started here as a session would start it.
fn with_mcp_servers(mut report: Report, dir: Option<&Path>) -> Report {
    let config = dir.and_then(|dir| config::load(dir, None).ok().flatten());
    let here = env::current_dir().unwrap_or_default();
    let (servers, excluded) = config.map_or_else(Default::default, |config| {
        let excluded = config.excluded_variables();
        (config.mcp_servers, excluded)
    });
    let proxy = match connect::proxy() {
        Ok(proxy) => proxy,
        Err(error) => {
            for name in servers.keys() {
                let why = format!("not started: {error}");
                report
                    .checks
                    .push(Check::new(Status::Fail, format!("mcp {name}"), why));
            }
            return report;
        }
    };
    crate::mcp::register_tokens(
        &servers,
        |variable| env::var(variable).ok(),
        &mut report.redactor,
    );
    for (name, said) in crate::mcp::status(&servers, &here, &excluded, &proxy, &report.redactor) {
        let subject = format!("mcp {name}");
        report.checks.push(match said {
            Ok(detail) => Check::new(Status::Ok, subject, detail),
            Err(why) => Check::new(Status::Fail, subject, why),
        });
    }
    report
}

fn with_file_tools(mut report: Report) -> Report {
    report.checks.push(file_tools());
    report
}

fn file_tools() -> Check {
    let opened = env::current_dir().and_then(|cwd| Workspace::open(&cwd, &[]));
    match opened {
        Ok(_) => Check::new(Status::Ok, "file tools", "available"),
        Err(error) => Check::new(Status::Note, "file tools", error.to_string()),
    }
}

/// Writes the report's lines to `out`.
fn print(out: &mut impl Write, report: &Report) -> io::Result<()> {
    lines(report)
        .iter()
        .try_for_each(|line| writeln!(out, "{line}"))
}

/// The report's checks, one line each, then a line naming those that
/// failed, redacted by its redactor, since a line can quote a URL or a
/// value from the configuration, and any of those can hold a key.
fn lines(report: &Report) -> Vec<String> {
    let failed: Vec<&str> = report
        .checks
        .iter()
        .filter(|check| check.status == Status::Fail)
        .map(|check| check.subject.as_str())
        .collect();
    let last = if failed.is_empty() {
        "Nothing failed.".to_owned()
    } else {
        format!("{} failed: {}", failed.len(), failed.join(", "))
    };
    report
        .checks
        .iter()
        .map(Check::to_string)
        .chain(iter::once(last))
        .map(|line| report.redactor.redact(&line).into_owned())
        .collect()
}

/// Every check, given where the configuration and the data live, the value
/// of `OPENCLANK_MODEL`, the keychain, how variables are looked up, and how
/// an endpoint is reached.
fn checks(
    config_dir: Option<&Path>,
    data_dir: Option<&Path>,
    model_variable: Result<Option<ModelRef>, ConfigError>,
    keychain: &dyn Keychain,
    variable: &dyn Fn(&str) -> Option<OsString>,
    reach: &Reach,
) -> Report {
    let mut redactor = Redactor::new();
    let configured = match model_variable {
        Ok(model_variable) => configuration(
            config_dir,
            data_dir,
            model_variable,
            &KeyReader { keychain, variable },
            reach,
            &mut redactor,
        ),
        Err(error) => Ok((
            vec![Check::new(Status::Fail, "configuration", error.to_string())],
            false,
        )),
    };
    let (mut checks, network) = configured.unwrap_or_else(|error| {
        (
            vec![Check::new(Status::Fail, "configuration", error.to_string())],
            false,
        )
    });
    checks.push(match keychain.unavailable() {
        None => Check::new(Status::Ok, "keychain", "available"),
        Some(error) => Check::new(Status::Note, "keychain", error.to_string()),
    });
    checks.push(data(data_dir));
    checks.push(Check::new(Status::Ok, "commands", launch::COMMANDS));
    checks.push(Check::ok_or_note(
        "sandbox",
        sandbox(network, config_dir, data_dir),
    ));
    Report { checks, redactor }
}

/// Whether auto's sandbox works in the working directory, or why not.
fn sandbox(
    network: bool,
    config_dir: Option<&Path>,
    data_dir: Option<&Path>,
) -> Result<String, String> {
    let here = env::current_dir().unwrap_or_default();
    let own = data_dir.map_or_else(Vec::new, |data| paths::own(config_dir, data));
    crate::command::status(network, &here, &own)
}

/// Whether sessions can be kept in `dir`: a directory, or nothing yet,
/// since the first session creates it.
fn data(dir: Option<&Path>) -> Check {
    let Some(dir) = dir else {
        return Check::new(
            Status::Fail,
            "data",
            "no data directory: set OPENCLANK_DATA_DIR",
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

/// Whether an endpoint speaking a protocol answers at a base URL; why not
/// when it doesn't.
type Reach = dyn Fn(Protocol, &str) -> Result<(), ReachError>;

/// `base_url` as a line shows it: its scheme, host, port and path, without
/// the user information or the query, either of which can hold a key.
fn shown(base_url: &str) -> String {
    Url::parse(base_url).map_or_else(
        |_| String::new(),
        |url| {
            format!(
                "{}://{}",
                url.scheme(),
                &url[Position::BeforeHost..Position::AfterPath]
            )
        },
    )
}

/// Where the checks read keys from.
struct KeyReader<'a> {
    keychain: &'a dyn Keychain,
    variable: &'a dyn Fn(&str) -> Option<OsString>,
}

/// The configuration's checks, and whether it gives sandboxed commands the
/// network.
fn configuration(
    dir: Option<&Path>,
    data_dir: Option<&Path>,
    model_variable: Option<ModelRef>,
    reader: &KeyReader<'_>,
    reach: &Reach,
    redactor: &mut Redactor,
) -> Result<(Vec<Check>, bool), RedactError> {
    let Some(dir) = dir else {
        return Ok((
            vec![Check::new(
                Status::Fail,
                "configuration",
                "no configuration directory: set OPENCLANK_CONFIG_DIR",
            )],
            false,
        ));
    };
    let path = dir.join(config::FILE);
    let config = match config::load(dir, model_variable) {
        Ok(Some(config)) => config,
        Ok(None) => {
            let detail = format!("none at {}", path.display());
            return Ok((
                vec![Check::new(Status::Fail, "configuration", detail)],
                false,
            ));
        }
        Err(error) => {
            let detail = error.to_string();
            return Ok((
                vec![Check::new(Status::Fail, "configuration", detail)],
                false,
            ));
        }
    };
    let network = config.network;
    let keys = KeyStore::new(reader.keychain, dir, reader.variable);
    let mut endpoints = Vec::with_capacity(config.endpoints.len());
    let mut model_reached = true;
    for (id, endpoint) in &config.endpoints {
        let mut check = self::endpoint(id, endpoint, &keys, redactor)?;
        if check.status == Status::Ok {
            match reach(endpoint.protocol, &endpoint.base_url) {
                Ok(()) => check.detail.push_str(", reachable"),
                Err(error) => {
                    check = Check::new(Status::Fail, check.subject, error.to_string());
                    model_reached &= config
                        .model
                        .as_ref()
                        .is_none_or(|model| model.endpoint != *id);
                }
            }
        }
        endpoints.push(check);
    }
    let mut checks = vec![
        Check::new(Status::Ok, "configuration", path.display().to_string()),
        model(config, data_dir, model_reached),
    ];
    checks.extend(endpoints);
    Ok((checks, network))
}

/// Whether the session's model can be used: chosen and in the catalog, the
/// list refreshed into `data_dir` included, with its price when the catalog
/// has one, and its endpoint `reached`.
fn model(config: Config, data_dir: Option<&Path>, reached: bool) -> Check {
    let fail = |detail: String| Check::new(Status::Fail, "model", detail);
    let Some(model) = config.model else {
        return fail("none chosen: set `model` in the configuration".to_owned());
    };
    let name = model.to_string();
    if connect::is_echo(&model) {
        return match connect::echo(&model, &Redactor::new()) {
            Ok(_) => Check::new(
                Status::Ok,
                "model",
                format!("{name}, built in, offline and free"),
            ),
            Err(error) => fail(error.to_string()),
        };
    }
    let catalog = match models::load(data_dir, config.models) {
        Ok(catalog) => catalog,
        Err(error) => return fail(error.to_string()),
    };
    if !reached {
        return fail(format!("{name}: its endpoint can't be reached"));
    }
    let Some(entry) = catalog.entry(&model) else {
        return Check::new(
            Status::Note,
            "model",
            format!("{name} {}", connect::assumed_limits()),
        );
    };
    let detail = entry.prices.as_ref().map_or_else(
        || format!("{name}, price unknown: its cost is not counted"),
        |prices| {
            format!(
                "{name}, ${} in and ${} out per million tokens",
                prices.input, prices.output
            )
        },
    );
    Check::new(Status::Ok, "model", detail)
}

/// Whether an endpoint's key can be read and used, and its description by
/// its adapter. The key joins `redactor` first, so that it is redacted from
/// whatever any line quotes.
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
            Err(error) => return Ok(Check::new(Status::Fail, subject, error.to_string())),
        },
        None => "no key".to_owned(),
    };
    Ok(
        match check_endpoint(id, endpoint.protocol, &endpoint.base_url) {
            Ok(()) => Check::new(
                Status::Ok,
                subject,
                format!("{}, {key}", shown(&endpoint.base_url)),
            ),
            Err(error) => Check::new(Status::Fail, subject, error.to_string()),
        },
    )
}

#[cfg(test)]
mod tests;
