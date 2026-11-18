//! The command adapter: it runs each command as `shell -c <command>` in the
//! workspace, with the environment fixed when the session started, through
//! the command supervisor on Linux and the runner elsewhere.

#[cfg(target_os = "linux")]
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oclank_core::record::Exit;
#[cfg(target_os = "linux")]
use oclank_core::tools::Stopped;
use oclank_core::tools::command::{CommandBackend, CommandError};
use oclank_core::tools::{ShellCall, Stop};

#[cfg(target_os = "linux")]
use super::client::{self, Account, Failure};
use super::environment::Environment;
#[cfg(target_os = "linux")]
use super::transport::{Completion, Ownership, SandboxSpec};

/// What every command of a session runs with.
pub(super) struct Backend {
    pub(super) shell: String,
    pub(super) workspace: String,
    pub(super) environment: Environment,
    /// This executable, which serves as the supervisor.
    #[cfg(target_os = "linux")]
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
    #[cfg(target_os = "linux")]
    let self_exe = std::env::current_exe()?;
    // The libtest executable has no supervisor entry point.
    #[cfg(all(target_os = "linux", test))]
    let self_exe =
        std::env::var_os("OCLANK_FIXTURE_COMMAND_BINARY").map_or(self_exe, PathBuf::from);
    Ok(Arc::new(Backend {
        shell: text(super::shell(std::env::var_os("PATH").as_deref())?)?,
        workspace: text(workspace.to_owned())?,
        environment: Environment::new(std::env::vars_os(), excluded),
        #[cfg(target_os = "linux")]
        self_exe,
    }))
}

impl CommandBackend for Backend {
    fn run(
        &self,
        call: &ShellCall,
        stop: &Stop,
        output: &mut dyn FnMut(&[u8]),
    ) -> Result<Exit, CommandError> {
        #[cfg(target_os = "linux")]
        return self.supervised(call, stop, output);
        #[cfg(not(target_os = "linux"))]
        super::runner::run(
            Path::new(&self.shell),
            call.command(),
            Path::new(&self.workspace),
            &self.environment,
            stop,
            output,
        )
    }

    fn locate(&self, program: &str) -> Option<PathBuf> {
        std::env::split_paths(self.environment.path()?)
            .map(|directory| Path::new(&self.workspace).join(directory).join(program))
            .find(|candidate| super::executable(candidate))
    }
}

#[cfg(target_os = "linux")]
impl Backend {
    /// Runs `call` under its own command supervisor.
    fn supervised(
        &self,
        call: &ShellCall,
        stop: &Stop,
        output: &mut dyn FnMut(&[u8]),
    ) -> Result<Exit, CommandError> {
        let argv = [
            self.shell.clone(),
            "-c".to_owned(),
            call.command().to_owned(),
        ];
        let spec = SandboxSpec {
            lookup: Cow::Borrowed(&self.shell),
            argv: Cow::Borrowed(&argv),
            cwd: Cow::Borrowed(&self.workspace),
            environment: Cow::Owned(self.environment.text()),
            timeout_ms: u64::try_from(call.timeout().as_millis()).unwrap_or(u64::MAX),
            engine_pid: std::process::id(),
        };
        ended(client::run(&self.self_exe, &spec, stop, output))
    }
}

/// How the supervisor's account of a command reaches the session.
#[cfg(target_os = "linux")]
fn ended(account: Result<Account, Failure>) -> Result<Exit, CommandError> {
    match account {
        Ok(Account::Report(report)) if report.ownership == Ownership::Unknown => {
            Err(CommandError::Unconfirmed(
                "its supervisor could not confirm that everything it started stopped".to_owned(),
            ))
        }
        Ok(Account::Report(report)) => match report.completion {
            Completion::Exited => Ok(report.exit),
            Completion::TimedOut => Err(Stopped::TimedOut.into()),
            Completion::Cancelled => Err(Stopped::Cancelled.into()),
        },
        Ok(Account::LaunchError(error)) => Err(CommandError::Start(
            std::io::Error::from_raw_os_error(error.errno),
        )),
        Ok(Account::Lost) => Err(CommandError::Unconfirmed(
            "its supervisor stopped without reporting".to_owned(),
        )),
        Err(Failure::Stopped(stopped)) => Err(stopped.into()),
        Err(error @ (Failure::Spawn(_) | Failure::Mapping | Failure::Spec(_))) => {
            Err(CommandError::Start(std::io::Error::other(error)))
        }
        Err(error @ (Failure::Wait(_) | Failure::NoExitAfterKill)) => {
            Err(CommandError::Unconfirmed(error.to_string()))
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
