//! The command adapter: it runs each command as `shell -c <command>` in
//! the workspace, with the environment fixed when the session started,
//! through the command supervisor.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oclank_core::capture::CaptureContext;
use oclank_core::record::{
    ContentHash, ErrorClass, ErrorInfo, Ownership, ProcessIdentity, ProcessOutcome, ToolStatus,
};
use oclank_core::tools::command::{
    CommandBackend, CommandFailure, PreparedCommand as Prepared, ReleasedCommand,
};
use oclank_core::tools::{ShellCall, Stop};

use super::client::{self, Account, Failure};
use super::environment::Environment;
use super::transport::{Completion, SandboxSpec};

/// What every command of a session runs with.
pub(super) struct Backend {
    pub(super) shell: String,
    pub(super) workspace: String,
    pub(super) environment: Arc<Environment>,
    pub(super) self_exe: PathBuf,
}

/// The backend for commands in `workspace`: the shell found on the `PATH`
/// and your environment without the variables `excluded` names.
///
/// # Errors
///
/// Returns the failure to find a shell or this executable, or a path that
/// is not UTF-8.
pub(crate) fn open(
    workspace: &Path,
    excluded: &[String],
) -> std::io::Result<Arc<dyn CommandBackend>> {
    let text = |path: PathBuf| {
        path.into_os_string().into_string().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "a path is not UTF-8")
        })
    };
    let self_exe = std::env::current_exe()?;
    // The libtest executable has no supervisor entry point.
    #[cfg(test)]
    let self_exe =
        std::env::var_os("OCLANK_FIXTURE_COMMAND_BINARY").map_or(self_exe, PathBuf::from);
    Ok(Arc::new(Backend {
        shell: text(super::shell(std::env::var_os("PATH").as_deref())?)?,
        workspace: text(workspace.to_owned())?,
        environment: Arc::new(Environment::new(std::env::vars_os(), excluded)),
        self_exe,
    }))
}

/// One command, ready to run.
struct Invocation {
    argv: [String; 3],
    shell: String,
    workspace: String,
    environment: Arc<Environment>,
    self_exe: PathBuf,
    timeout_ms: u64,
}

impl CommandBackend for Backend {
    fn prepare(&self, call: &ShellCall, stop: &Stop) -> Result<Box<dyn Prepared>, CommandFailure> {
        stop.check()?;
        Ok(Box::new(self.invocation(call)))
    }
}

impl Backend {
    fn invocation(&self, call: &ShellCall) -> Invocation {
        Invocation {
            argv: [
                self.shell.clone(),
                "-c".to_owned(),
                call.command().to_owned(),
            ],
            shell: self.shell.clone(),
            workspace: self.workspace.clone(),
            environment: Arc::clone(&self.environment),
            self_exe: self.self_exe.clone(),
            timeout_ms: u64::try_from(call.timeout().as_millis()).unwrap_or(u64::MAX),
        }
    }
}

impl Prepared for Invocation {
    fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.timeout_ms)
    }

    fn env_policy(&self) -> &ContentHash {
        self.environment.hash()
    }

    fn run(
        self: Box<Self>,
        context: &CaptureContext,
        stop: &Stop,
        started: &mut dyn FnMut(ProcessIdentity, u32) -> bool,
    ) -> Result<ReleasedCommand, CommandFailure> {
        let spec = SandboxSpec {
            lookup: Cow::Borrowed(&self.shell),
            argv: Cow::Borrowed(&self.argv),
            cwd: Cow::Borrowed(&self.workspace),
            environment: Cow::Borrowed(self.environment.variables()),
            timeout_ms: self.timeout_ms,
            engine_pid: std::process::id(),
        };
        let released = client::run_guarded(
            &self.self_exe,
            &spec,
            context,
            stop,
            || {},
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
