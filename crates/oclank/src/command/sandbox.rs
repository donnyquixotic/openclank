//! The Linux sandbox full-auto's commands run in. Bubblewrap gives each
//! command its own user, PID, IPC and network namespaces, no nested user
//! namespaces, a new session and no life past its parent. Everything is
//! read-only but the workspace and the session's temp directory, and within
//! those Git's hooks and configuration and OpenClank's own files stay
//! read-only. A seccomp filter refuses Unix sockets.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rustix::process::Pid;

use super::environment::Environment;
use super::runner::{Launch, Reach};
use super::temp::TempDir;

mod seccomp;

/// The sandbox for one workspace: the bubblewrap found for it, and the two
/// places its commands may write, links followed.
pub(crate) struct Sandbox {
    bwrap: PathBuf,
    workspace: PathBuf,
    temp: PathBuf,
    /// OpenClank's configuration and data directories.
    own: Vec<PathBuf>,
    /// Every `.oclank` directory in the workspace holding a `config.toml`
    /// when the sandbox was set up, ignored files left out.
    projects: Vec<PathBuf>,
    filter: Vec<u8>,
}

/// Why commands can't run in the sandbox here.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unavailable {
    #[error("bubblewrap isn't installed (sudo apt install bubblewrap)")]
    Missing,
    #[error(
        "this system stops bubblewrap creating a user namespace (Ubuntu's AppArmor restriction, or a container)"
    )]
    Namespaces,
    #[error("bubblewrap at {} failed: {message}", bwrap.display())]
    Failed { bwrap: PathBuf, message: String },
    #[error("the sandbox has no socket filter for this processor")]
    Processor,
}

/// A directory or file bound over the writable places.
enum Bind {
    /// Onto itself, so that a command can't rename it away.
    Writable(PathBuf),
    ReadOnly(PathBuf),
}

impl Sandbox {
    /// The sandbox for `workspace` and `temp`, run by the [`launcher`]
    /// outside both.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable::Missing`] when no such `bwrap` is on `path`,
    /// and [`Unavailable::Processor`] on a processor the filter has no
    /// numbers for.
    pub(crate) fn find(
        path: Option<&OsStr>,
        workspace: &Path,
        temp: &Path,
        own: &[PathBuf],
    ) -> Result<Self, Unavailable> {
        let filter = seccomp::program().ok_or(Unavailable::Processor)?;
        let (workspace, temp) = (real(workspace), real(temp));
        Ok(Self {
            bwrap: launcher(path, &[&workspace, &temp])?,
            projects: projects(&workspace),
            workspace,
            temp,
            own: own.iter().map(|directory| real(directory)).collect(),
            filter,
        })
    }

    /// Bubblewrap's version, once a command ran in this sandbox.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable::Namespaces`] when bubblewrap could not make
    /// its namespaces, and [`Unavailable::Failed`] with its first line of
    /// complaint for any other failure.
    pub(crate) fn probe(&self) -> Result<String, Unavailable> {
        let failed = |message: String| Unavailable::Failed {
            bwrap: self.bwrap.clone(),
            message,
        };
        let version = Command::new(&self.bwrap)
            .arg("--version")
            .output()
            .map_err(|error| failed(error.to_string()))?;
        let mut launch = self
            .launch(Path::new("/bin/sh"), "true", &Environment::new([], &[]))
            .map_err(|error| failed(error.to_string()))?;
        let ran = launch
            .command
            .stdin(Stdio::null())
            .output()
            .map_err(|error| failed(error.to_string()))?;
        if ran.status.success() {
            return Ok(String::from_utf8_lossy(&version.stdout).trim().to_owned());
        }
        let stderr = String::from_utf8_lossy(&ran.stderr);
        let complaint = stderr.lines().next().unwrap_or_default().trim();
        // Bubblewrap's words when the kernel, AppArmor or a container's
        // filter refuses it a namespace or the loopback in one.
        Err(
            if ["namespace", "uid map", "RTM_NEWADDR"]
                .iter()
                .any(|word| complaint.contains(word))
            {
                Unavailable::Namespaces
            } else {
                failed(complaint.to_owned())
            },
        )
    }

    /// `shell -c command` in this sandbox, in the workspace with
    /// `environment` and `$TMPDIR` at the temp directory.
    ///
    /// # Errors
    ///
    /// Returns the failure to pass the filter on or to make a missing Git
    /// hooks or `modules` directory, or configuration file, before it is
    /// bound read-only.
    pub(super) fn launch(
        &self,
        shell: &Path,
        command: &str,
        environment: &Environment,
    ) -> io::Result<Launch> {
        let (filter, mut writer) = io::pipe()?;
        writer.write_all(&self.filter)?;
        drop(writer);
        let mut launched = Command::new(&self.bwrap);
        launched.args([
            "--unshare-user",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-net",
            "--disable-userns",
            "--new-session",
            "--die-with-parent",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
        ]);
        for place in [&self.workspace, &self.temp] {
            launched.arg("--bind").arg(place).arg(place);
        }
        for bind in self.protections()? {
            let (flag, path) = match &bind {
                Bind::Writable(path) => ("--bind", path),
                Bind::ReadOnly(path) => ("--ro-bind", path),
            };
            launched.arg(flag).arg(path).arg(path);
        }
        launched
            .arg("--setenv")
            .arg("TMPDIR")
            .arg(&self.temp)
            .arg("--seccomp")
            .arg(filter.as_raw_fd().to_string())
            .arg("--chdir")
            .arg(&self.workspace)
            .arg("--")
            .arg(shell)
            .arg("-c")
            .arg(command)
            .current_dir(&self.workspace)
            .env_clear()
            .envs(environment.variables());
        inherit(&mut launched, filter.into());
        Ok(Launch {
            command: launched,
            reach: Reach::Namespace,
        })
    }

    /// What is bound over the writable places, in order: the workspace's
    /// Git directory as [`repository`] binds it, each `.oclank` onto itself
    /// with its `config.toml` read-only, and OpenClank's own directories
    /// read-only.
    fn protections(&self) -> io::Result<Vec<Bind>> {
        let mut binds = Vec::new();
        let git = self.workspace.join(".git");
        if git.is_dir() {
            repository(&git, &mut binds)?;
        }
        for project in &self.projects {
            binds.push(Bind::Writable(project.clone()));
            binds.push(Bind::ReadOnly(project.join("config.toml")));
        }
        binds.extend(
            self.own
                .iter()
                .filter(|directory| {
                    (directory.starts_with(&self.workspace) || directory.starts_with(&self.temp))
                        && directory.exists()
                })
                .cloned()
                .map(Bind::ReadOnly),
        );
        Ok(binds)
    }
}

/// `path` with its links followed; as it is when it doesn't exist yet, and
/// so holds no link to follow.
fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The first `bwrap` on `path` whose file, links followed, is outside each
/// of `outside`, so that no command can put its own in its place.
fn launcher(path: Option<&OsStr>, outside: &[&Path]) -> Result<PathBuf, Unavailable> {
    path.into_iter()
        .flat_map(std::env::split_paths)
        .filter(|directory| directory.is_absolute())
        .filter_map(|directory| fs::canonicalize(directory.join("bwrap")).ok())
        .find(|file| {
            !outside.iter().any(|place| file.starts_with(place)) && super::executable(file)
        })
        .ok_or(Unavailable::Missing)
}

/// Every `.oclank` directory under `workspace` that holds a `config.toml`,
/// skipping what Git ignores and `.git` itself.
fn projects(workspace: &Path) -> Vec<PathBuf> {
    ignore::WalkBuilder::new(workspace)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_name() == "config.toml"
                && entry
                    .path()
                    .parent()
                    .is_some_and(|parent| parent.ends_with(".oclank"))
        })
        .filter_map(|entry| Some(entry.path().parent()?.to_owned()))
        .collect()
}

/// Binds the Git directory `dir` onto itself, then its hooks, its
/// configuration files and its `modules` read-only, each made when missing
/// so that a command can't make it. Each submodule's own
/// directory under `modules` is bound the same way, and no submodule can be
/// added inside.
fn repository(dir: &Path, binds: &mut Vec<Bind>) -> io::Result<()> {
    binds.push(Bind::Writable(dir.to_owned()));
    let (hooks, config, modules) = (dir.join("hooks"), dir.join("config"), dir.join("modules"));
    for directory in [&hooks, &modules] {
        if fs::symlink_metadata(directory).is_err() {
            fs::create_dir(directory)?;
        }
    }
    if fs::symlink_metadata(&config).is_err() {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&config)?;
    }
    binds.extend([Bind::ReadOnly(hooks), Bind::ReadOnly(config)]);
    // A worktree's configuration counts once `extensions.worktreeConfig`
    // is set, so each is made when missing, and each linked worktree's
    // directory is bound onto itself, as is the directory that holds them.
    let worktrees = dir.join("worktrees");
    let linked: Vec<PathBuf> = fs::read_dir(&worktrees)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.is_dir())
        .collect();
    if !linked.is_empty() {
        binds.push(Bind::Writable(worktrees));
    }
    for admin in std::iter::once(dir.to_owned()).chain(linked) {
        let config = admin.join("config.worktree");
        if fs::symlink_metadata(&config).is_err() {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&config)?;
        }
        if admin != dir {
            binds.push(Bind::Writable(admin));
        }
        binds.push(Bind::ReadOnly(config));
    }
    binds.push(Bind::ReadOnly(modules.clone()));
    submodules(&modules, binds)
}

/// Binds every submodule's Git directory under `dir`, a directory that
/// holds `HEAD`; a submodule named with a slash sits a level deeper.
fn submodules(dir: &Path, binds: &mut Vec<Bind>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if !path.is_dir() {
            continue;
        }
        if path.join("HEAD").is_file() {
            repository(&path, binds)?;
        } else {
            submodules(&path, binds)?;
        }
    }
    Ok(())
}

/// The processes in the PID namespace that the bubblewrap whose pid is
/// `bwrap` made: its own child, the command and everything it started.
///
/// # Errors
///
/// Returns the failure to read `/proc` for bubblewrap or its child.
pub(super) fn members(bwrap: Pid) -> io::Result<Vec<Pid>> {
    let bwrap = bwrap.as_raw_nonzero();
    let children = fs::read_to_string(format!("/proc/{bwrap}/task/{bwrap}/children"))?;
    let child = children
        .split_ascii_whitespace()
        .next()
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let namespace = fs::read_link(format!("/proc/{child}/ns/pid"))?;
    // A child that shares this process's namespace isn't sandboxed, and
    // its namespace holds every process of yours.
    if namespace == fs::read_link("/proc/self/ns/pid")? {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    }
    Ok(fs::read_dir("/proc")?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let pid = Pid::from_raw(entry.file_name().to_str()?.parse().ok()?)?;
            (fs::read_link(entry.path().join("ns/pid")).ok()? == namespace).then_some(pid)
        })
        .collect())
}

/// Keeps `descriptor` open in `command`'s program, and in no other child.
#[expect(
    unsafe_code,
    reason = "only a pre-exec hook, which runs between fork and exec, can hand a descriptor to one child"
)]
fn inherit(command: &mut Command, descriptor: OwnedFd) {
    // SAFETY: the hook makes one fcntl call, which is async-signal-safe, and
    // allocates nothing.
    unsafe {
        command.pre_exec(move || {
            rustix::io::fcntl_setfd(&descriptor, rustix::io::FdFlags::empty())
                .map_err(io::Error::from)
        });
    }
}

/// `doctor`'s line on the sandbox: whether a command runs in it here, tried
/// in an empty temp directory with your `PATH`.
pub(crate) fn status() -> String {
    let path = std::env::var_os("PATH");
    let here = std::env::current_dir().unwrap_or_default();
    status_in(path.as_deref(), &here)
}

/// [`status`] with `path` as the `PATH`, from `here`, whose `bwrap` it never
/// runs, as a session there wouldn't.
fn status_in(path: Option<&OsStr>, here: &Path) -> String {
    let temp = match TempDir::create() {
        Ok(temp) => temp,
        Err(error) => {
            return format!(
                "unavailable: no temp directory to try it in: {error}. Full-auto needs --no-sandbox"
            );
        }
    };
    let tried = Sandbox::find(path, temp.path(), temp.path(), &[]).and_then(|mut sandbox| {
        sandbox.bwrap = launcher(path, &[&real(here), temp.path()])?;
        Ok((sandbox.probe()?, sandbox.bwrap))
    });
    match tried {
        Ok((version, bwrap)) => format!("works: {version} at {}", bwrap.display()),
        Err(error) => unavailable(&error),
    }
}

/// How `doctor` and full-auto say that the sandbox can't run, and what
/// full-auto needs then.
pub(crate) fn unavailable(error: &Unavailable) -> String {
    format!("unavailable: {error}. Full-auto needs --no-sandbox")
}

#[cfg(test)]
mod tests;
