//! The command adapter: it runs each command in the session's shell in the
//! workspace, with the environment fixed when the session started, in the
//! sandbox or outside as the session says.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use openclank_core::frontend::WideFolder;
use openclank_core::permissions::ModeChoice;
use openclank_core::record::{Exit, PermissionMode, Sandbox};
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
    /// Whether the session is in auto without the sandbox, so auto runs
    /// commands as you.
    pub(super) unsandboxed: AtomicBool,
    /// Whether sandboxed commands share your network, which the sandbox
    /// reads too, so a change while it starts reaches it.
    pub(super) network: Arc<AtomicBool>,
    /// OpenClank's configuration and data directories and the files linked
    /// into them.
    pub(super) own: Vec<PathBuf>,
    /// OpenClank's data directory, where the sandbox keeps its lock.
    pub(super) data: PathBuf,
    /// The session's temp directory, where sandboxed commands write.
    pub(super) temp: TempDir,
    /// Started once, at the first command or switch that needs it, and kept
    /// to the session's end, on or off.
    pub(super) sandbox: OnceLock<sandbox::Sandbox>,
}

/// The backend for commands in `workspace`: the shell found on the `PATH`,
/// your environment without the variables `excluded` names, and for auto
/// a sandbox, with your network when `network` says, that keeps `own`
/// read-only and its lock in `data`. The session's temp directory, where
/// sandboxed commands write, becomes part of `workspace`.
///
/// # Errors
///
/// Returns the failure to find a shell or to make the session's temp
/// directory.
pub(crate) fn open(
    workspace: &mut Workspace,
    excluded: &[String],
    network: bool,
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
        unsandboxed: false.into(),
        network: Arc::new(network.into()),
        own: own.to_vec(),
        data: data.to_owned(),
        temp,
        sandbox: OnceLock::new(),
    }))
}

/// Whether `workspace` is a root, such as `/`, or your home folder.
pub(crate) fn wide_folder(workspace: &Path) -> Option<WideFolder> {
    let real = |path: &Path| fs::canonicalize(path).ok();
    let workspace = real(workspace)?;
    // A root has no parent: `/`, or a drive's on Windows.
    if workspace.parent().is_none() {
        return Some(WideFolder::Root);
    }
    std::env::home_dir()
        .is_some_and(|home| real(&home) == Some(workspace))
        .then_some(WideFolder::Home)
}

/// Refuses auto's sandbox in `workspace` where it is your home folder or a
/// root, which it can't protect.
///
/// # Errors
///
/// Returns the refusal, worded for you.
pub(crate) fn in_a_project(workspace: &Path) -> Result<(), String> {
    match wide_folder(workspace) {
        None => Ok(()),
        Some(WideFolder::Home | WideFolder::Root) => Err("Auto's sandbox can't protect your home folder or a root, such as / or C:\\: a command could change your shell's start files and the programs you run. Use auto in a project folder; here, use ask, allow or auto (no sandbox).".to_owned()),
    }
}

/// `doctor`'s line on auto's sandbox in `workspace`: that it works, or as
/// the error why auto is refused there, with the `network` or without and
/// with `own` kept read-only.
pub(crate) fn status(network: bool, workspace: &Path, own: &[PathBuf]) -> Result<String, String> {
    let Err(why) = in_a_project(workspace) else {
        return sandbox::status_here(network, workspace, own);
    };
    Err(match sandbox::status(network) {
        Ok(works) => sandbox::not_here(&works, &why),
        // Every program is inside a root, so none there is taken for the
        // sandbox's, installed or not.
        Err(_) if workspace.parent().is_none() => why,
        Err(unavailable) => unavailable,
    })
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

    /// Starts the sandbox unless it has started: never in your home folder
    /// or at a root, and only once one command ran in it.
    fn start_sandbox(&self) -> Result<(), String> {
        // A refusal isn't kept, so the next try sees what you fixed.
        if self.sandbox.get().is_none() {
            in_a_project(&self.workspace)?;
            let started = self.probed()?;
            self.sandbox.get_or_init(|| started);
        }
        Ok(())
    }

    /// The sandbox for auto, once one command ran in it.
    fn probed(&self) -> Result<sandbox::Sandbox, String> {
        sandbox::Sandbox::find(
            self.environment.path(),
            &self.workspace,
            self.temp.path(),
            &self.own,
            false,
        )
        .and_then(|mut found| {
            found.share_network(Arc::clone(&self.network));
            found.share_lock(&self.data);
            found.probe().map(|_| found)
        })
        .map_err(|error| match error {
            sandbox::Unavailable::NotRun(
                unprotected @ (sandbox::NotRun::Linked { .. }
                | sandbox::NotRun::Missing { .. }
                | sandbox::NotRun::NoGit { .. }),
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
        match (sandbox, self.sandbox.get()) {
            (Sandbox::Outside, _) => Ok(Launch::plain(
                &self.shell,
                call.command(),
                &self.workspace,
                &self.environment,
            )),
            (Sandbox::Sandboxed | Sandbox::SandboxedWithNetwork, Some(sandbox)) => sandbox
                .launch(&self.shell, call.command(), &self.environment)
                .map_err(|error| match error {
                    #[cfg(target_os = "linux")]
                    sandbox::NotRun::Filter(error) => CommandError::Start(error),
                    #[cfg(windows)]
                    unrun @ (sandbox::NotRun::Unicode(_)
                    | sandbox::NotRun::Request(_)
                    | sandbox::NotRun::Movable { .. }) => CommandError::NotRun(unrun.to_string()),
                    unprotected @ (sandbox::NotRun::Linked { .. }
                    | sandbox::NotRun::Missing { .. }
                    | sandbox::NotRun::NoGit { .. }) => {
                        CommandError::NotRun(unprotected.to_string())
                    }
                }),
            (Sandbox::Sandboxed | Sandbox::SandboxedWithNetwork, None) => Err(CommandError::Start(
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
        let runs = self.runs();
        if runs != AutoRuns::Unsandboxed {
            self.start_sandbox()?;
        }
        Ok(runs)
    }

    fn switch(&self, choice: ModeChoice) -> Result<AutoRuns, String> {
        match choice {
            ModeChoice::Mode(PermissionMode::Auto) => self.start_sandbox()?,
            ModeChoice::Mode(
                PermissionMode::Read | PermissionMode::Ask | PermissionMode::Allow,
            )
            | ModeChoice::AutoWithoutSandbox => {}
        }
        let unsandboxed = choice == ModeChoice::AutoWithoutSandbox;
        self.unsandboxed.store(unsandboxed, Ordering::Relaxed);
        Ok(self.runs())
    }

    fn shell(&self) -> Shell {
        self.runs_in
    }

    fn set_network(&self, network: bool) -> AutoRuns {
        self.network.store(network, Ordering::Relaxed);
        self.runs()
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests;
