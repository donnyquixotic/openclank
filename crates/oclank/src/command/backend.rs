//! The command adapter lends retained native facts and releases only reaped supervisor accounts.

use std::borrow::Cow;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use oclank_core::capture::CaptureContext;
use oclank_core::record::{
    ContentHash, ErrorClass, ErrorInfo, Ownership, ProcessIdentity, ProcessOutcome, ToolStatus,
};
use oclank_core::tools::command::{
    CommandBackend, CommandFacts, CommandFailure, PreparedCommand as Prepared, ReleasedCommand,
};
use oclank_core::tools::{ShellCall, Stop};

use super::client::{self, Account, Failure};
use super::environment::BuiltEnvironment;
use super::transport::{Completion, SandboxSpec};
use super::{DataRoots, PrepareError, PreparedCommand, SearchPath};
use crate::repository::Binding;

/// Fixed session-start process configuration and immutable native inputs.
pub(super) struct Backend {
    pub(super) search: SearchPath,
    pub(super) binding: Binding,
    pub(super) data: std::sync::Arc<DataRoots>,
    pub(super) environment: std::sync::Arc<[(OsString, OsString)]>,
    pub(super) home: Option<PathBuf>,
    pub(super) self_exe: PathBuf,
}

/// Opens commands only for a bound scope, capturing PATH and environment once at startup.
pub(crate) fn open(
    binding: &Binding,
    recorded_data: &Path,
    canonical_data: &Path,
) -> Result<Option<std::sync::Arc<dyn CommandBackend>>, PrepareError> {
    let worktree = match binding {
        Binding::Repository { worktree, .. } | Binding::Plain(worktree) => Path::new(worktree),
        Binding::Unbound(_) => return Ok(None),
    };
    Ok(Some(std::sync::Arc::new(Backend {
        search: SearchPath::new(worktree, std::env::var_os("PATH").as_deref())?,
        binding: binding.clone(),
        data: std::sync::Arc::new(DataRoots::new(recorded_data, canonical_data)?),
        environment: std::env::vars_os().collect(),
        home: std::env::var_os("HOME").map(PathBuf::from),
        self_exe: {
            let self_exe = std::env::current_exe()?;
            // The libtest executable has no supervisor entry point.
            #[cfg(test)]
            let self_exe =
                std::env::var_os("OCLANK_FIXTURE_COMMAND_BINARY").map_or(self_exe, PathBuf::from);
            self_exe
        },
    })))
}

/// One call retains its native facts, default environment and unchanged deadline together.
struct Invocation {
    command: PreparedCommand,
    data: std::sync::Arc<DataRoots>,
    environment: BuiltEnvironment,
    snapshot: std::sync::Arc<[(OsString, OsString)]>,
    self_exe: PathBuf,
    timeout_ms: u64,
}

impl CommandBackend for Backend {
    fn prepare(&self, call: &ShellCall, stop: &Stop) -> Result<Box<dyn Prepared>, CommandFailure> {
        Ok(Box::new(self.prepare_invocation(call, stop)?))
    }

    fn script_path(
        &self,
        value: &str,
        stop: &Stop,
    ) -> Result<oclank_core::tools::command::ScriptPathFacts, CommandFailure> {
        stop.check()?;
        let result = super::paths::script_path(&self.search.worktree, value, &self.data)
            .map_err(|error| CommandFailure::Preparation(error.to_string()))?;
        stop.check()?;
        Ok(result)
    }
}

impl Backend {
    fn prepare_invocation(
        &self,
        call: &ShellCall,
        stop: &Stop,
    ) -> Result<Invocation, CommandFailure> {
        stop.check()?;
        let command = self
            .search
            .prepare_command(call.argv().to_vec(), &self.binding)
            .map_err(|error| preparation(call, &error))?;
        let environment =
            BuiltEnvironment::new(&self.environment, self.home.as_deref(), &self.search, &[])
                .map_err(|error| CommandFailure::Preparation(error.to_string()))?;
        stop.check()?;
        Ok(Invocation {
            command,
            data: std::sync::Arc::clone(&self.data),
            environment,
            snapshot: std::sync::Arc::clone(&self.environment),
            self_exe: self.self_exe.clone(),
            timeout_ms: u64::try_from(call.timeout().as_millis()).unwrap_or(u64::MAX),
        })
    }
}

impl Prepared for Invocation {
    fn facts(&self) -> CommandFacts<'_> {
        let executable = self.command.executable();
        CommandFacts {
            values: self.command.values(&self.data).collect(),
            spellings: self.command.spellings().collect(),
            data_roots: self.data.spellings(),
            names: executable.names(),
            canonical: executable.canonical(),
            worktree_components: Path::new(executable.canonical())
                .strip_prefix(self.command.worktree())
                .ok()
                .map(|path| {
                    path.components()
                        .filter_map(|component| match component {
                            Component::Normal(value) => Some(value.as_encoded_bytes()),
                            _ => None,
                        })
                        .collect()
                }),
            words: &executable.argv()[1..],
            arguments: self.command.argument_facts().collect(),
            floor_paths: self.command.floor_facts(),
        }
    }

    fn lookup(&self) -> &str {
        self.command.executable().lookup()
    }

    fn argv(&self) -> &[String] {
        self.command.executable().argv()
    }

    fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.timeout_ms)
    }

    fn env_policy(&self) -> &ContentHash {
        self.environment.hash()
    }

    fn configure_rule(
        &mut self,
        pass: &[String],
        timeout: std::time::Duration,
    ) -> Result<(), CommandFailure> {
        if timeout.is_zero() || timeout > self.timeout() {
            return Err(CommandFailure::Preparation(
                "invalid command rule timeout".into(),
            ));
        }
        let environment = self
            .environment
            .with_pass(&self.snapshot, pass)
            .map_err(|error| CommandFailure::Preparation(error.to_string()))?;
        self.environment = environment;
        self.timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        Ok(())
    }

    fn run(
        self: Box<Self>,
        context: &CaptureContext,
        stop: &Stop,
        spawned: &mut dyn FnMut(),
        started: &mut dyn FnMut(ProcessIdentity, u32) -> bool,
    ) -> Result<ReleasedCommand, CommandFailure> {
        let executable = self.command.executable();
        let spec = SandboxSpec {
            lookup: Cow::Borrowed(executable.lookup()),
            argv: Cow::Borrowed(executable.argv()),
            cwd: Cow::Borrowed(self.command.worktree().to_str().ok_or_else(|| {
                CommandFailure::Preparation("command worktree is not UTF-8".into())
            })?),
            environment: Cow::Borrowed(self.environment.variables()),
            timeout_ms: self.timeout_ms,
            terminal: super::transport::Terminal::Inherited,
            engine_pid: std::process::id(),
        };
        let released = client::run_guarded(
            &self.self_exe,
            &spec,
            context,
            stop,
            spawned,
            |identity, command| started(identity, command.pgid),
        )
        .map_err(|error| failure(&error))?;
        let (account, stdout, stderr, duration) = released.into_parts();
        let (status, class, message, exit, process) = account_fields(account);
        Ok(ReleasedCommand {
            status,
            error: class.map(|class| ErrorInfo {
                class,
                message: message.clone(),
            }),
            message,
            exit,
            process,
            duration,
            stdout,
            stderr,
        })
    }
}

/// Formats a pre-execution failure without exposing native values before engine screening.
fn preparation(call: &ShellCall, error: &PrepareError) -> CommandFailure {
    CommandFailure::Preparation(match error {
        PrepareError::NotFound => format!("Command not found: {}.", call.argv()[0]),
        PrepareError::Io(error) => format!("{} cannot be run: {:?}.", call.argv()[0], error.kind()),
        error => error.to_string(),
    })
}

/// Keeps an unreaped native failure distinct from every pre-spawn refusal.
fn failure(error: &Failure) -> CommandFailure {
    match error {
        Failure::Stopped(stopped) => CommandFailure::Stopped(*stopped),
        Failure::Spawn(kind) => CommandFailure::Spawn(*kind),
        Failure::Mapping | Failure::Spec(_) | Failure::Capture(_) => {
            CommandFailure::Preparation(error.to_string())
        }
        Failure::Wait(kind) => CommandFailure::Wait(*kind),
        Failure::NoExitAfterKill => CommandFailure::NoExitAfterKill,
        Failure::StartedRejected => CommandFailure::Abandoned,
    }
}

/// Execution facts kept independent from capture preparation or publication.
type AccountFields = (
    ToolStatus,
    Option<ErrorClass>,
    String,
    Option<oclank_core::record::Exit>,
    ProcessOutcome,
);

/// Translates only a released native account into record execution fields.
fn account_fields(account: Account) -> AccountFields {
    match account {
        Account::Report { pgid, report } => {
            let (status, class, message) = match report.completion {
                Completion::Cancelled => (
                    ToolStatus::Cancelled,
                    Some(ErrorClass::Cancelled),
                    "Command cancelled.".into(),
                ),
                Completion::TimedOut => (
                    ToolStatus::Timeout,
                    Some(ErrorClass::Timeout),
                    "Command timed out.".into(),
                ),
                Completion::Exited => match report.exit {
                    oclank_core::record::Exit::Code(0) => {
                        (ToolStatus::Ok, None, "Command exited with code 0.".into())
                    }
                    exit => (
                        ToolStatus::Error,
                        Some(ErrorClass::Execution),
                        match exit {
                            oclank_core::record::Exit::Code(code) => {
                                format!("Command exited with code {code}.")
                            }
                            oclank_core::record::Exit::Signal(signal) => {
                                format!("Command stopped by signal {signal}.")
                            }
                        },
                    ),
                },
            };
            (
                status,
                class,
                message,
                Some(report.exit),
                ProcessOutcome {
                    pgid: Some(pgid),
                    reaped: report.ownership == Ownership::Known,
                    ownership: report.ownership,
                },
            )
        }
        Account::LaunchError(error) => (
            ToolStatus::Error,
            Some(ErrorClass::Io),
            format!(
                "The command could not be started: {:?}.",
                std::io::Error::from_raw_os_error(error.errno).kind()
            ),
            None,
            ProcessOutcome {
                pgid: None,
                reaped: true,
                ownership: Ownership::Known,
            },
        ),
        Account::Lost { pgid, completion } => {
            let (status, class) = match completion {
                Completion::Exited => (ToolStatus::Error, ErrorClass::Execution),
                Completion::TimedOut => (ToolStatus::Timeout, ErrorClass::Timeout),
                Completion::Cancelled => (ToolStatus::Cancelled, ErrorClass::Cancelled),
            };
            (status, Some(class), "The command's supervisor stopped without reporting. A process started by this command may still be running.".into(), None, ProcessOutcome { pgid, reaped: false, ownership: Ownership::Unknown })
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
pub(super) mod tests;
