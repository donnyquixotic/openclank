//! What every session starts from: the connection to the chosen model, and a
//! new session in the data directory on it, under the first policy and
//! bindings. `exec` and the interactive session start the same way.

use std::env;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oclank_core::provider::{Limits, ModelRefError};
use oclank_core::record::{
    Bindings, Budgets, ConfigSource, IdentityPathError, Layout, PermissionMode, Policy,
    SandboxKind, SandboxState, SessionId, WriteError, Writer,
};
use oclank_core::redact::Redactor;
use oclank_core::session::{EventSink, Pause, Registry, Session, SessionError, Setup};

use crate::config::{self, ConfigError};
use crate::connect::{self, ConnectError, Connection};
use crate::keys::{self, KeyStore};
use crate::paths;
use crate::policy_sources::start::StartError;
use crate::repository;
use crate::store::FileSystem;

mod interaction;
pub(crate) use interaction::Interaction;

/// The most output a request asks for; a model that allows less lowers it.
const MAX_OUTPUT_TOKENS: u32 = 16_384;

/// The longest a response may go silent before its request fails.
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// The longest one request may take from start to end.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(600);

/// The most model requests one turn makes.
const MAX_STEPS: u32 = 32;

/// Why the sandbox is unavailable in this build, as the policy and doctor
/// say it.
pub(crate) const NO_SANDBOX_PROBE: &str = "this build does not probe the sandbox";

/// Why a session could not start.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LaunchError {
    #[error("no data directory: set OCLANK_DATA_DIR")]
    NoDataDir,
    #[error("no configuration directory: set OCLANK_CONFIG_DIR")]
    NoConfigDir,
    #[error("no configuration at {}", .0.display())]
    NotConfigured(PathBuf),
    #[error("no model chosen: set `model` in {}, or pass --model", .0.display())]
    NoModel(PathBuf),
    #[error("--model: {0}")]
    ModelArg(ModelRefError),
    #[error("a session identity path holds a key or a credential's shape and cannot be recorded")]
    KeyInPath,
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error("the working directory: {0}")]
    WorkingDir(io::Error),
    #[error(transparent)]
    Sources(#[from] StartError),
    #[error(transparent)]
    Scope(#[from] repository::ScopeError),
    #[error(transparent)]
    Identity(#[from] IdentityPathError),
    #[error("the data directory: {0}")]
    DataDirectory(io::Error),
    #[error("startup output: {0}")]
    Output(io::Error),
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[cfg(target_os = "linux")]
    #[error("command backend: {0}")]
    Commands(#[from] crate::command::PrepareError),
}

impl LaunchError {
    /// Headless relaxation needs a distinct status before any session record exists.
    pub(crate) const fn exit_code(&self) -> u8 {
        if matches!(self, Self::Sources(StartError::Headless)) {
            2
        } else {
            1
        }
    }

    /// Whether the failure is that a value read could not be withheld, which
    /// nothing may quote.
    pub(crate) const fn unscreenable(&self) -> bool {
        matches!(self, Self::Connect(ConnectError::Redact(_)))
    }
}

/// The runtime a session's engine runs on: one worker thread, with timers
/// and I/O.
pub(crate) fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
}

/// The connection to the model `flag` names, or else `OCLANK_MODEL`, or
/// else the configuration. The built-in echo is chosen without reading the
/// configuration at all.
pub(crate) fn connection(
    flag: Option<&str>,
    redactor: &mut Redactor,
) -> Result<Connection, LaunchError> {
    let chosen = match flag {
        Some(text) => Some(text.parse().map_err(LaunchError::ModelArg)?),
        None => config::model_variable()?,
    };
    if let Some(model) = chosen.as_ref().filter(|model| connect::is_echo(model)) {
        return Ok(connect::echo(model)?);
    }
    let dir = paths::config_dir().ok_or(LaunchError::NoConfigDir)?;
    let file = dir.join(config::FILE);
    let mut config =
        config::load(&dir, chosen)?.ok_or_else(|| LaunchError::NotConfigured(file.clone()))?;
    let model = config.model.take().ok_or(LaunchError::NoModel(file))?;
    if connect::is_echo(&model) {
        return Ok(connect::echo(&model)?);
    }
    let variable = |name: &str| env::var_os(name);
    let keychain = keys::os_keychain();
    let keys = KeyStore::new(keychain.as_ref(), &dir, &variable);
    Ok(connect::connect(&model, config, &keys, redactor)?)
}

/// The session and the validated cap its interface must present.
pub(crate) struct Started {
    pub(crate) session: Session,
    pub(crate) max_mode: PermissionMode,
}

/// Starts only after the selected source load and any baseline update complete.
pub(crate) fn start(
    connection: Connection,
    mode: PermissionMode,
    events: EventSink,
    interaction: Interaction,
) -> Result<Started, LaunchError> {
    let data = paths::data_dir().ok_or(LaunchError::NoDataDir)?;
    let cwd = env::current_dir().map_err(LaunchError::WorkingDir)?;
    if connection.redactor.finds_credential(&cwd.to_string_lossy()) {
        return Err(LaunchError::KeyInPath);
    }
    crate::filesystem::create_data_directory(&data).map_err(LaunchError::DataDirectory)?;
    #[cfg(target_os = "linux")]
    let recorded_data = data.clone();
    let data = std::fs::canonicalize(data).map_err(LaunchError::DataDirectory)?;
    let selection = repository::Selection::discover(&cwd, &data)?;
    let binding = selection.binding()?;
    if selection.credential_in_locators(&connection.redactor)?
        || binding
            .identities()
            .into_iter()
            .any(|path| connection.redactor.finds_credential(path))
    {
        return Err(LaunchError::KeyInPath);
    }
    let loaded = crate::policy_sources::start::load(
        &data,
        binding.sources().as_ref(),
        mode,
        &sandbox(),
        &connection.redactor,
        |loss, target| interaction.confirm(loss, target, &connection.redactor),
    )?;
    let opened = repository::open(&selection, &data);
    interaction::diagnostics(&loaded.diagnostics, &connection.redactor)
        .map_err(LaunchError::Output)?;
    if let Some(reason) = opened.unavailable {
        interaction::notice(
            &format!(
                "File tools are off: {}.",
                reason.notice(&connection.redactor)
            ),
            &connection.redactor,
        )
        .map_err(LaunchError::Output)?;
    }
    let id = SessionId::generate();
    let layout = Layout::new(data.join("sessions").join(id.to_string()));
    #[cfg(target_os = "linux")]
    let shell = if matches!(
        loaded.policy.mode,
        PermissionMode::Ask | PermissionMode::AutoEdit
    ) {
        crate::command::open(&binding, &recorded_data, &data)?
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let shell = None;
    let sources = Arc::new(crate::policy_sources::asynchronous::Sources::new(
        data,
        binding.clone(),
        Arc::clone(&connection.redactor),
    ));
    let new = binding.session(id);
    let redactor = Arc::clone(&connection.redactor);
    let writer = Writer::create(Arc::new(FileSystem), redactor, layout, new)?;
    let max_mode = loaded.max_mode;
    let mut setup = setup(connection, loaded.policy, max_mode);
    setup.commands = loaded.commands;
    setup.sources = Some(sources);
    setup.reads = opened.reads;
    setup.writes = opened.writes;
    setup.shell = shell;
    Ok(Started {
        session: Session::start(writer, setup, events)?,
        max_mode,
    })
}

pub(crate) fn sandbox() -> SandboxState {
    SandboxState {
        available: false,
        kind: SandboxKind::None,
        reason: Some(NO_SANDBOX_PROBE.to_owned()),
    }
}

fn setup(connection: Connection, policy: Policy, max_mode: PermissionMode) -> Setup {
    let model = connection.binding;
    Setup {
        commands: oclank_core::permissions::CommandRules::default(),
        sources: None,
        max_mode,
        policy,
        bindings: Bindings {
            planner: model.clone(),
            implementer: model.clone(),
            reviewer: model.clone(),
            session_model: model,
            budgets: Budgets {
                session_usd: None,
                task_usd: None,
            },
            style: "normal".to_owned(),
            source: ConfigSource::Initial,
        },
        provider: connection.provider,
        prices: connection.prices,
        models: Arc::new(connection.models),
        system: oclank_core::behavior::implementer_prefix(),
        limits: Limits {
            max_output_tokens: MAX_OUTPUT_TOKENS,
            idle_timeout: IDLE_TIMEOUT,
            total_timeout: TOTAL_TIMEOUT,
        },
        max_steps: MAX_STEPS,
        tools: Registry::default(),
        reads: None,
        writes: None,
        shell: None,
        pause: Arc::new(Clock),
    }
}

/// Waits on the runtime's clock.
struct Clock;

impl Pause for Clock {
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(tokio::time::sleep(duration))
    }

    /// From the clock's nanoseconds: spreading retries needs no stronger
    /// randomness.
    fn jitter(&self) -> f64 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.subsec_nanos());
        f64::from(nanos % 2001) / 1000.0 - 1.0
    }
}

/// Uses the ordinary startup configuration with a fixture-owned connection and policy.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn fixture_setup(connection: Connection, policy: Policy) -> Setup {
    setup(connection, policy, PermissionMode::FullAuto)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod permissions;
    mod sources;

    #[test]
    fn shared_startup_supplies_the_literal_behavior_and_records_normal_style() {
        let connection = connect::echo(&"echo/echo".parse().unwrap()).unwrap();
        let setup = setup(
            connection,
            oclank_core::permissions::builtin_policy(PermissionMode::AutoEdit, sandbox()),
            PermissionMode::FullAuto,
        );
        assert_eq!(setup.system, oclank_core::behavior::implementer_prefix());
        assert_eq!(setup.bindings.style, "normal");
        assert_eq!(setup.policy.mode, PermissionMode::AutoEdit);
    }
}
