//! The command adapter: it runs each command in the session's shell in the
//! workspace, with the environment fixed when the session started, in the
//! sandbox or outside as the session says.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use openclank_core::record::{Exit, Sandbox};
use openclank_core::tools::command::{AutoRuns, CommandBackend, CommandError, Shell};
use openclank_core::tools::{ShellCall, Stop};
use openclank_core::workspace::Workspace;

use super::environment::Environment;
use super::runner::Launch;
use super::sandbox;
use super::temp::TempDir;

/// What every command of a session runs with.
pub(super) struct Backend {
    pub(super) shell: PathBuf,
    /// Which shell `shell` is.
    pub(super) runs_in: Shell,
    pub(super) workspace: PathBuf,
    pub(super) environment: Environment,
    /// Whether you turned the sandbox off, at the start or since, so auto
    /// runs commands as you.
    pub(super) unsandboxed: AtomicBool,
    /// Whether sandboxed commands share your network.
    pub(super) network: AtomicBool,
    /// OpenClank's configuration and data directories.
    pub(super) own: Vec<PathBuf>,
    /// OpenClank's data directory, where the sandbox keeps its lock.
    pub(super) data: PathBuf,
    /// The session's temp directory, where sandboxed commands write.
    pub(super) temp: TempDir,
    /// How auto runs commands, settled the first time it starts.
    pub(super) auto: OnceLock<Placing>,
}

/// Where auto runs the commands it doesn't ask about.
pub(super) enum Placing {
    Sandbox(sandbox::Sandbox),
    Unsandboxed,
}

/// The backend for commands in `workspace`: the shell found on the `PATH`,
/// your environment without the variables `excluded` names, and for
/// auto as `runs` says, with a sandbox that keeps `own` read-only and its
/// lock in `data`. The session's temp directory, where sandboxed commands
/// write, becomes part of `workspace`.
///
/// # Errors
///
/// Returns the failure to find a shell or to make the session's temp
/// directory.
pub(crate) fn open(
    workspace: &mut Workspace,
    excluded: &[String],
    runs: AutoRuns,
    own: &[PathBuf],
    data: &Path,
) -> io::Result<Arc<dyn CommandBackend>> {
    let temp = TempDir::create()?;
    workspace.add_temp(temp.path())?;
    let (shell, runs_in) = super::shell(std::env::var_os("PATH").as_deref(), workspace.root())?;
    Ok(Arc::new(Backend {
        shell,
        runs_in,
        workspace: workspace.root().to_owned(),
        environment: Environment::new(std::env::vars_os(), excluded).in_workspace(workspace.root()),
        unsandboxed: (runs == AutoRuns::Unsandboxed).into(),
        network: (runs == AutoRuns::SandboxedWithNetwork).into(),
        own: own.to_vec(),
        data: data.to_owned(),
        temp,
        auto: OnceLock::new(),
    }))
}

impl Backend {
    /// How auto runs commands now.
    fn runs(&self) -> AutoRuns {
        if self.unsandboxed.load(Ordering::Relaxed) {
            AutoRuns::Unsandboxed
        } else if self.network.load(Ordering::Relaxed) {
            AutoRuns::SandboxedWithNetwork
        } else {
            AutoRuns::Sandboxed
        }
    }

    /// Starts auto: never in your home directory or at a root, and only
    /// once one command ran in the sandbox, unless it is off.
    fn start_auto(&self) -> Result<Placing, String> {
        self.in_a_project()?;
        match self.runs() {
            AutoRuns::Unsandboxed => Ok(Placing::Unsandboxed),
            AutoRuns::Sandboxed => self.sandbox(false),
            AutoRuns::SandboxedWithNetwork => self.sandbox(true),
        }
    }

    /// Refuses your home directory and a root, such as `/`, where the
    /// sandbox would protect nothing and auto doesn't start.
    fn in_a_project(&self) -> Result<(), String> {
        let real = |path: &Path| fs::canonicalize(path).ok();
        let workspace = real(&self.workspace);
        // A root has no parent: `/`, or a drive's on Windows.
        if workspace
            .as_deref()
            .is_some_and(|path| path.parent().is_none())
            || std::env::home_dir().is_some_and(|home| real(&home) == workspace)
        {
            return Err("Auto mode doesn't start in your home directory or at a root, such as / or C:\\, where the sandbox would protect nothing. Start it in a project folder.".to_owned());
        }
        Ok(())
    }

    /// The sandbox for auto, with the `network` or without.
    fn sandbox(&self, network: bool) -> Result<Placing, String> {
        sandbox::Sandbox::find(
            self.environment.path(),
            &self.workspace,
            self.temp.path(),
            &self.own,
            network,
        )
        .and_then(|mut found| {
            found.share_lock(&self.data);
            found.probe().map(|_| Placing::Sandbox(found))
        })
        .map_err(|error| match error {
            sandbox::Unavailable::NotRun(
                unprotected @ (sandbox::NotRun::Linked { .. } | sandbox::NotRun::NoGit { .. }),
            ) => unprotected.to_string(),
            #[cfg(windows)]
            sandbox::Unavailable::NotRun(movable @ sandbox::NotRun::Movable { .. }) => {
                movable.to_string()
            }
            unavailable => format!("sandbox {}", sandbox::unavailable(&unavailable)),
        })
    }

    /// How `call` starts where `sandbox` says.
    fn launch(&self, call: &ShellCall, sandbox: Sandbox) -> Result<Launch, CommandError> {
        match (sandbox, self.auto.get()) {
            (Sandbox::Outside, _) => Ok(Launch::plain(
                &self.shell,
                call.command(),
                &self.workspace,
                &self.environment,
            )),
            (
                Sandbox::Sandboxed | Sandbox::SandboxedWithNetwork,
                Some(Placing::Sandbox(sandbox)),
            ) => sandbox
                .launch(&self.shell, call.command(), &self.environment)
                .map_err(|error| match error {
                    #[cfg(target_os = "linux")]
                    sandbox::NotRun::Filter(error) => CommandError::Start(error),
                    #[cfg(windows)]
                    unrun @ (sandbox::NotRun::Unicode(_)
                    | sandbox::NotRun::Request(_)
                    | sandbox::NotRun::Movable { .. }) => CommandError::NotRun(unrun.to_string()),
                    unprotected @ (sandbox::NotRun::Linked { .. }
                    | sandbox::NotRun::NoGit { .. }) => {
                        CommandError::NotRun(unprotected.to_string())
                    }
                }),
            (Sandbox::Sandboxed | Sandbox::SandboxedWithNetwork, _) => Err(CommandError::Start(
                io::Error::other("auto has no sandbox running"),
            )),
        }
    }
}

impl CommandBackend for Backend {
    fn run(
        &self,
        call: &ShellCall,
        sandbox: Sandbox,
        stop: &Stop,
        output: &mut dyn FnMut(&[u8]),
    ) -> Result<Exit, CommandError> {
        super::runner::run(self.launch(call, sandbox)?, stop, output)
    }

    fn locate(&self, program: &str) -> Option<PathBuf> {
        std::env::split_paths(self.environment.path()?)
            .flat_map(|directory| super::named(&self.workspace.join(directory), program))
            .find(|candidate| super::executable(candidate))
    }

    fn auto(&self) -> Result<AutoRuns, String> {
        // A refusal isn't kept, so the next try sees what you fixed.
        if self.auto.get().is_none() {
            let started = self.start_auto()?;
            self.auto.get_or_init(|| started);
        }
        Ok(self.runs())
    }

    fn drop_sandbox(&self) -> Result<(), String> {
        self.in_a_project()?;
        self.unsandboxed.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn shell(&self) -> Shell {
        self.runs_in
    }

    fn set_network(&self, network: bool) {
        self.network.store(network, Ordering::Relaxed);
        if let Some(Placing::Sandbox(sandbox)) = self.auto.get() {
            sandbox.share_network(network);
        }
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests;
