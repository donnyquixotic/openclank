//! The Linux sandbox full-auto's commands run in. Bubblewrap gives each
//! command its own user, PID, IPC and network namespaces, no nested user
//! namespaces, a new session and no life past its parent. Everything is
//! read-only but the workspace and the session's temp directory, and within
//! those the workspace's `.git` and OpenClank's own files stay read-only, so
//! a Git command that writes `.git` has to run outside. A seccomp filter
//! refuses Unix sockets.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write as _};
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;

use ignore::WalkState;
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
    /// Every `.oclank/config.toml` in the workspace when the sandbox was
    /// set up.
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
    /// Returns the failure to pass the filter on.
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
        let protected = self.protected();
        // A mount point can't be renamed or removed, so binding each folder
        // above a protected path onto itself keeps a command from moving
        // that folder away and putting a writable path in its place.
        let pinned: BTreeSet<&Path> = protected
            .iter()
            .flat_map(|path| {
                let place = self.place(path);
                path.ancestors()
                    .skip(1)
                    .take_while(move |folder| Some(*folder) != place)
            })
            .collect();
        let writable = [self.workspace.as_path(), &self.temp]
            .into_iter()
            .chain(pinned);
        for path in writable {
            launched.arg("--bind").arg(path).arg(path);
        }
        for path in &protected {
            launched.arg("--ro-bind").arg(path).arg(path);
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

    /// What stays read-only within the writable places, links followed,
    /// as far as it exists: the workspace's `.git`, the directory a `.git`
    /// file there names, each project configuration and OpenClank's own
    /// directories.
    fn protected(&self) -> Vec<PathBuf> {
        let git = self.workspace.join(".git");
        let named = fs::read_to_string(&git).ok().and_then(|file| {
            let named = file
                .strip_prefix("gitdir: ")?
                .trim_end_matches(['\r', '\n']);
            Some(self.workspace.join(named))
        });
        std::iter::once(&git)
            .chain(&named)
            .chain(&self.projects)
            .chain(&self.own)
            .filter_map(|path| fs::canonicalize(path).ok())
            .filter(|path| self.place(path).is_some())
            .collect()
    }

    /// The writable place that holds `path`, if one does.
    fn place(&self, path: &Path) -> Option<&Path> {
        [self.workspace.as_path(), &self.temp]
            .into_iter()
            .find(|place| path.starts_with(place))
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

/// Every `.oclank/config.toml` under `workspace`, ignored or not, outside
/// `.git`.
fn projects(workspace: &Path) -> Vec<PathBuf> {
    let (found, configs) = mpsc::channel();
    ignore::WalkBuilder::new(workspace)
        .standard_filters(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build_parallel()
        .run(|| {
            let found = found.clone();
            Box::new(move |entry| {
                if let Ok(entry) = entry
                    && entry.file_name() == "config.toml"
                    && entry
                        .path()
                        .parent()
                        .is_some_and(|parent| parent.ends_with(".oclank"))
                {
                    found.send(entry.into_path()).ok();
                }
                WalkState::Continue
            })
        });
    drop(found);
    configs.into_iter().collect()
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
        Err(error) => return format!("unavailable: no temp directory to try it in: {error}"),
    };
    let tried = Sandbox::find(path, temp.path(), temp.path(), &[]).and_then(|mut sandbox| {
        sandbox.bwrap = launcher(path, &[&real(here), temp.path()])?;
        Ok((sandbox.probe()?, sandbox.bwrap))
    });
    match tried {
        Ok((version, bwrap)) => format!("works: {version} at {}", bwrap.display()),
        Err(error) => format!("unavailable: {error}"),
    }
}

#[cfg(test)]
mod tests;
