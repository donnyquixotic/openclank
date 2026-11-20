//! The Linux sandbox full-auto's commands run in. Bubblewrap gives each
//! command its own user, PID and IPC namespaces, its own network unless
//! your configuration shares yours, no nested user namespaces, a new session
//! and no life past its parent. Everything is
//! read-only but the workspace and the session's temp directory, and within
//! those the workspace's `.git` and `.oclank` and OpenClank's own files stay
//! read-only, so a Git command that writes `.git` has to run outside. A
//! command doesn't run when the path to one of these goes through a link
//! inside the writable places, which a command could change. A seccomp filter
//! refuses Unix and VM sockets, and every Unix socket pair but a stream or
//! seqpacket one.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write as _};
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Component, Path, PathBuf};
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
    /// OpenClank's configuration and data directories, as written.
    own: Vec<PathBuf>,
    /// Whether commands share your network, as your configuration says.
    network: bool,
    filter: Vec<u8>,
}

/// Why a command didn't run in the sandbox.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NotRun {
    /// A protected folder is reached through `link`, inside a writable
    /// place, so a command could point it elsewhere.
    #[error(
        "Not run: the sandbox can't protect `{}`, because `{}` is a link a command could change. Replace the link with what it points to, or use another mode or `--no-sandbox`.",
        path.display(),
        link.display()
    )]
    Linked { path: PathBuf, link: PathBuf },
    #[error("the sandbox could not take its socket filter: {0}")]
    Filter(#[from] io::Error),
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
    #[error(transparent)]
    NotRun(#[from] NotRun),
}

impl Sandbox {
    /// The sandbox for `workspace` and `temp`, run by the [`launcher`]
    /// outside both, its commands sharing your network when `network`
    /// says.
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
        network: bool,
    ) -> Result<Self, Unavailable> {
        let filter = seccomp::program().ok_or(Unavailable::Processor)?;
        let (workspace, temp) = (real(workspace), real(temp));
        Ok(Self {
            bwrap: launcher(path, &[&workspace, &temp])?,
            workspace,
            temp,
            own: own.to_vec(),
            network,
            filter,
        })
    }

    /// Bubblewrap's version, once a command ran in this sandbox.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable::Namespaces`] when bubblewrap could not make
    /// its namespaces, [`Unavailable::NotRun`] when the command could not
    /// start, and [`Unavailable::Failed`] with its first line of complaint
    /// for any other failure.
    pub(crate) fn probe(&self) -> Result<String, Unavailable> {
        let failed = |message: String| Unavailable::Failed {
            bwrap: self.bwrap.clone(),
            message,
        };
        let version = Command::new(&self.bwrap)
            .arg("--version")
            .output()
            .map_err(|error| failed(error.to_string()))?;
        let mut launch = self.launch(Path::new("/bin/sh"), "true", &Environment::new([], &[]))?;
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
    /// Returns [`NotRun::Linked`] when a protected folder is reached through
    /// a link a command could change, and the failure to pass the filter on.
    pub(super) fn launch(
        &self,
        shell: &Path,
        command: &str,
        environment: &Environment,
    ) -> Result<Launch, NotRun> {
        let protected = self.protected()?;
        let (filter, mut writer) = io::pipe()?;
        writer.write_all(&self.filter)?;
        drop(writer);
        let mut launched = Command::new(&self.bwrap);
        launched.args([
            "--unshare-user",
            "--unshare-pid",
            "--unshare-ipc",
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
        if !self.network {
            launched.arg("--unshare-net");
        }
        // A mount point can't be renamed or removed, so binding each folder
        // above a protected path onto itself keeps a command from moving
        // that folder away and putting a writable path in its place.
        let pinned: BTreeSet<&Path> = protected
            .iter()
            .flat_map(|path| {
                let place = self.place(path);
                path.ancestors()
                    .take_while(move |folder| Some(*folder) != place)
                    .skip(1)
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

    /// What stays read-only within the writable places, as far as it
    /// exists: the workspace's `.git` and the directory a `.git` file there
    /// names, its `.oclank`, and OpenClank's own directories, each where
    /// [`Sandbox::follow`] leads.
    fn protected(&self) -> Result<Vec<PathBuf>, NotRun> {
        let (git, project) = (self.workspace.join(".git"), self.workspace.join(".oclank"));
        // Read only as a plain file no larger than Git reads, so that a pipe
        // or a huge file a command made in its place can't stall the launch.
        let file = fs::symlink_metadata(&git)
            .is_ok_and(|found| found.is_file() && found.len() <= MAX_GIT_FILE);
        let named = file
            .then(|| fs::read(&git).ok())
            .flatten()
            .and_then(|file| {
                let mut named = file.strip_prefix(b"gitdir: ")?;
                // Git trims only the line's end, as a name may end in a space.
                while let [rest @ .., b'\r' | b'\n'] = named {
                    named = rest;
                }
                Some(self.workspace.join(OsStr::from_bytes(named)))
            });
        let mut protected = Vec::new();
        for path in std::iter::once(&git)
            .chain(&named)
            .chain([&project])
            .chain(&self.own)
        {
            if let Some(real) = self.follow(path)?
                && self.place(&real).is_some()
            {
                protected.push(real);
            }
        }
        Ok(protected)
    }

    /// Where `path`, as written, leads, with every link on the way followed;
    /// `None` when it doesn't exist.
    ///
    /// # Errors
    ///
    /// Returns [`NotRun::Linked`] at a link inside a writable place, which a
    /// command could point elsewhere between launches.
    fn follow(&self, path: &Path) -> Result<Option<PathBuf>, NotRun> {
        // What is left to walk, last part first, so a link's target takes
        // its place.
        let mut rest = parts(path);
        let mut real = PathBuf::new();
        let mut links = 0;
        while let Some(part) = rest.pop() {
            if part == ".." {
                real.pop();
                continue;
            }
            let next = real.join(&part);
            let Ok(found) = fs::symlink_metadata(&next) else {
                return Ok(None);
            };
            if !found.is_symlink() {
                real = next;
                continue;
            }
            if self.place(&next).is_some() {
                return Err(NotRun::Linked {
                    path: path.to_owned(),
                    link: next,
                });
            }
            links += 1;
            if links > MAX_LINKS {
                return Ok(None);
            }
            let Ok(target) = fs::read_link(&next) else {
                return Ok(None);
            };
            rest.extend(parts(&target));
        }
        Ok(Some(real))
    }

    /// The writable place that holds `path`, if one does.
    fn place(&self, path: &Path) -> Option<&Path> {
        [self.workspace.as_path(), &self.temp]
            .into_iter()
            .find(|place| path.starts_with(place))
    }
}

/// The parts of `path`, last first, `/` included and `.` left out.
fn parts(path: &Path) -> Vec<OsString> {
    path.components()
        .rev()
        .filter(|part| *part != Component::CurDir)
        .map(|part| part.as_os_str().to_owned())
        .collect()
}

/// The largest `.git` file read for the directory it names, as Git reads
/// none larger.
const MAX_GIT_FILE: u64 = 1024 * 1024;

/// How many links [`Sandbox::follow`] follows, as the kernel does, before
/// it takes a path to lead nowhere.
const MAX_LINKS: u32 = 40;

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

/// `doctor`'s line on the sandbox: whether a command runs in it here, with
/// the `network` or without, tried in an empty temp directory with your
/// `PATH`.
pub(crate) fn status(network: bool) -> String {
    let path = std::env::var_os("PATH");
    let here = std::env::current_dir().unwrap_or_default();
    status_in(path.as_deref(), &here, network)
}

/// [`status`] with `path` as the `PATH`, from `here`, whose `bwrap` it never
/// runs, as a session there wouldn't.
fn status_in(path: Option<&OsStr>, here: &Path, network: bool) -> String {
    let temp = match TempDir::create() {
        Ok(temp) => temp,
        Err(error) => {
            return format!(
                "unavailable: no temp directory to try it in: {error}. Full-auto needs --no-sandbox"
            );
        }
    };
    let tried =
        Sandbox::find(path, temp.path(), temp.path(), &[], network).and_then(|mut sandbox| {
            sandbox.bwrap = launcher(path, &[&real(here), temp.path()])?;
            Ok((sandbox.probe()?, sandbox.bwrap))
        });
    match tried {
        Ok((version, bwrap)) if network => {
            format!("works: {version} at {}, with network", bwrap.display())
        }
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
