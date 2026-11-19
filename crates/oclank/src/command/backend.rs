//! The command adapter: it runs each command as `shell -c <command>` in the
//! workspace, with the environment fixed when the session started.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use oclank_core::record::Exit;
use oclank_core::tools::command::{CommandBackend, CommandError};
use oclank_core::tools::{ShellCall, Stop};

use super::environment::Environment;
use super::runner::Launch;

/// What every command of a session runs with.
pub(super) struct Backend {
    pub(super) shell: PathBuf,
    pub(super) workspace: PathBuf,
    pub(super) environment: Environment,
}

/// The backend for commands in `workspace`: the shell found on the `PATH`
/// and your environment without the variables `excluded` names.
///
/// # Errors
///
/// Returns the failure to find a shell.
pub(crate) fn open(
    workspace: &Path,
    excluded: &[String],
) -> std::io::Result<Arc<dyn CommandBackend>> {
    Ok(Arc::new(Backend {
        shell: super::shell(std::env::var_os("PATH").as_deref())?,
        workspace: workspace.to_owned(),
        environment: Environment::new(std::env::vars_os(), excluded),
    }))
}

impl CommandBackend for Backend {
    fn run(
        &self,
        call: &ShellCall,
        stop: &Stop,
        output: &mut dyn FnMut(&[u8]),
    ) -> Result<Exit, CommandError> {
        let launch = Launch::plain(
            &self.shell,
            call.command(),
            &self.workspace,
            &self.environment,
        );
        super::runner::run(launch, stop, output)
    }

    fn locate(&self, program: &str) -> Option<PathBuf> {
        std::env::split_paths(self.environment.path()?)
            .map(|directory| self.workspace.join(directory).join(program))
            .find(|candidate| super::executable(candidate))
    }
}

#[cfg(test)]
mod tests;
