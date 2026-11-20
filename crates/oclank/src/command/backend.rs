//! The command adapter: it runs each command as `shell -c <command>` in the
//! workspace, with the environment fixed when the session started, in the
//! sandbox or outside as the session says.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use oclank_core::record::{Exit, Sandbox};
use oclank_core::tools::command::{CommandBackend, CommandError, FullAuto};
use oclank_core::tools::{ShellCall, Stop};
use oclank_core::workspace::Workspace;

use super::environment::Environment;
use super::runner::Launch;
#[cfg(target_os = "linux")]
use super::sandbox;
#[cfg(target_os = "linux")]
use super::temp::TempDir;
use crate::launch::Sandboxing;

/// What every command of a session runs with.
pub(super) struct Backend {
    pub(super) shell: PathBuf,
    pub(super) workspace: PathBuf,
    pub(super) environment: Environment,
    pub(super) sandboxing: Sandboxing,
    /// OpenClank's configuration and data directories.
    #[cfg(target_os = "linux")]
    pub(super) own: Vec<PathBuf>,
    /// The session's temp directory, where sandboxed commands write.
    #[cfg(target_os = "linux")]
    pub(super) temp: TempDir,
    /// How full-auto runs commands, settled the first time it starts.
    pub(super) full_auto: OnceLock<Placing>,
}

/// Where full-auto runs the commands it doesn't ask about.
pub(super) enum Placing {
    #[cfg(target_os = "linux")]
    Sandbox(sandbox::Sandbox),
    Unsandboxed,
}

/// The backend for commands in `workspace`: the shell found on the `PATH`,
/// your environment without the variables `excluded` names, and for
/// full-auto the sandbox unless `sandboxing` is off, which keeps `own`
/// read-only. On Linux the session's temp directory, where sandboxed
/// commands write, becomes part of `workspace`.
///
/// # Errors
///
/// Returns the failure to find a shell or to make the session's temp
/// directory.
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        unused_variables,
        clippy::needless_pass_by_ref_mut,
        reason = "only the Linux sandbox keeps OpenClank's own directories read-only and adds its temp directory to the workspace"
    )
)]
pub(crate) fn open(
    workspace: &mut Workspace,
    excluded: &[String],
    sandboxing: Sandboxing,
    own: &[PathBuf],
) -> io::Result<Arc<dyn CommandBackend>> {
    #[cfg(target_os = "linux")]
    let temp = TempDir::create()?;
    #[cfg(target_os = "linux")]
    workspace.add_temp(temp.path())?;
    Ok(Arc::new(Backend {
        shell: super::shell(std::env::var_os("PATH").as_deref())?,
        workspace: workspace.root().to_owned(),
        environment: Environment::new(std::env::vars_os(), excluded),
        sandboxing,
        #[cfg(target_os = "linux")]
        own: own.to_vec(),
        #[cfg(target_os = "linux")]
        temp,
        full_auto: OnceLock::new(),
    }))
}

impl Backend {
    /// Starts full-auto: never in your home directory or `/`, where the
    /// sandbox would protect nothing, and only once one command ran in the
    /// sandbox, unless it is off.
    fn start_full_auto(&self) -> Result<Placing, String> {
        let real = |path: &Path| fs::canonicalize(path).ok();
        let workspace = real(&self.workspace);
        if workspace.as_deref() == Some(Path::new("/"))
            || std::env::home_dir().is_some_and(|home| real(&home) == workspace)
        {
            return Err("Full-auto doesn't start in your home directory or /, where the sandbox would protect nothing. Start it in a project folder.".to_owned());
        }
        if self.sandboxing == Sandboxing::Off {
            return Ok(Placing::Unsandboxed);
        }
        self.sandbox()
    }

    #[cfg(target_os = "linux")]
    fn sandbox(&self) -> Result<Placing, String> {
        sandbox::Sandbox::find(
            self.environment.path(),
            &self.workspace,
            self.temp.path(),
            &self.own,
        )
        .and_then(|found| found.probe().map(|_| Placing::Sandbox(found)))
        .map_err(|error| match error {
            sandbox::Unavailable::NotRun(linked @ sandbox::NotRun::Linked { .. }) => {
                linked.to_string()
            }
            unavailable => format!("sandbox {}", sandbox::unavailable(&unavailable)),
        })
    }

    #[cfg(not(target_os = "linux"))]
    #[expect(
        clippy::unused_self,
        reason = "the same signature as the Linux sandbox's"
    )]
    fn sandbox(&self) -> Result<Placing, String> {
        Err(format!(
            "sandbox unavailable: {}. Full-auto needs --no-sandbox",
            crate::launch::NO_SANDBOX_PROBE
        ))
    }

    /// How `call` starts where `sandbox` says.
    fn launch(&self, call: &ShellCall, sandbox: Sandbox) -> Result<Launch, CommandError> {
        match (sandbox, self.full_auto.get()) {
            (Sandbox::Outside, _) => Ok(Launch::plain(
                &self.shell,
                call.command(),
                &self.workspace,
                &self.environment,
            )),
            #[cfg(target_os = "linux")]
            (Sandbox::Sandboxed, Some(Placing::Sandbox(sandbox))) => sandbox
                .launch(&self.shell, call.command(), &self.environment)
                .map_err(|error| match error {
                    sandbox::NotRun::Filter(error) => CommandError::Start(error),
                    linked @ sandbox::NotRun::Linked { .. } => {
                        CommandError::NotRun(linked.to_string())
                    }
                }),
            (Sandbox::Sandboxed, _) => Err(CommandError::Start(io::Error::other(
                "full-auto has no sandbox running",
            ))),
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
            .map(|directory| self.workspace.join(directory).join(program))
            .find(|candidate| super::executable(candidate))
    }

    fn full_auto(&self) -> Result<FullAuto, String> {
        // A refusal isn't kept, so the next try sees what you fixed.
        let placing = if let Some(placing) = self.full_auto.get() {
            placing
        } else {
            let started = self.start_full_auto()?;
            self.full_auto.get_or_init(|| started)
        };
        Ok(match placing {
            #[cfg(target_os = "linux")]
            Placing::Sandbox(_) => FullAuto::Sandboxed,
            Placing::Unsandboxed => FullAuto::Unsandboxed,
        })
    }
}

#[cfg(test)]
mod tests;
