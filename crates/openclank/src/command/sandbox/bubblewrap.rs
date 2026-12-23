//! Bubblewrap, the Linux sandbox: each command gets its own user, PID and
//! IPC namespaces, its own network unless your configuration shares yours,
//! no nested user namespaces, a new session and no life past its parent.
//! `/` is bound read-only with the writable places over it and the protected
//! paths over those, and a seccomp filter refuses Unix and VM sockets, and
//! every Unix socket pair but a stream or seqpacket one.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write as _};
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use rustix::process::Pid;

use super::{NotRun, Sandbox, Unavailable, real, seccomp, status_line};
use crate::command::environment::Environment;
use crate::command::runner::{Launch, Reach};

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
            launcher: launcher(path, &[&workspace, &temp])?,
            workspace,
            temp,
            own: own.to_vec(),
            network: Arc::new(network.into()),
            lock: None,
            filter,
        })
    }

    /// Bubblewrap's version and where it is, once a command ran in this
    /// sandbox.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable::Namespaces`] when bubblewrap could not make
    /// its namespaces, [`Unavailable::NotRun`] when the command could not
    /// start, and [`Unavailable::Failed`] with its first line of complaint
    /// for any other failure.
    pub(crate) fn probe(&self) -> Result<String, Unavailable> {
        let failed = |message: String| Unavailable::Failed {
            bwrap: self.launcher.clone(),
            message,
        };
        let version = Command::new(&self.launcher)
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
            let version = String::from_utf8_lossy(&version.stdout);
            return Ok(format!("{} at {}", version.trim(), self.launcher.display()));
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
    /// a link a command could change, [`NotRun::Missing`] when a file of
    /// OpenClank's own is a link to one a command could make,
    /// [`NotRun::NoGit`] when a missing `.git` can't be stood in for, and
    /// the failure to pass the filter on.
    pub(in crate::command) fn launch(
        &self,
        shell: &Path,
        command: &str,
        environment: &Environment,
    ) -> Result<Launch, NotRun> {
        let protected = self.protected()?;
        let (filter, mut writer) = io::pipe()?;
        writer.write_all(&self.filter)?;
        drop(writer);
        let mut launched = Command::new(&self.launcher);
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
        if !self.network() {
            launched.arg("--unshare-net");
        }
        // A mount point can't be renamed or removed, so each folder above a
        // protected path is bound onto itself.
        let writable = [self.workspace.as_path(), &self.temp]
            .into_iter()
            .chain(self.pinned(&protected));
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
}

/// The first `bwrap` on `path` whose file, links followed, is outside each
/// of `outside`, so that no command can put its own in its place.
fn launcher(path: Option<&OsStr>, outside: &[&Path]) -> Result<PathBuf, Unavailable> {
    path.into_iter()
        .flat_map(std::env::split_paths)
        .filter(|directory| directory.is_absolute())
        .filter_map(|directory| fs::canonicalize(directory.join("bwrap")).ok())
        .find(|file| {
            !outside.iter().any(|place| file.starts_with(place)) && crate::command::executable(file)
        })
        .ok_or(Unavailable::Missing)
}

/// The processes in the PID namespace that the bubblewrap whose pid is
/// `bwrap` made: its own child, the command and everything it started.
///
/// # Errors
///
/// Returns the failure to read `/proc` for bubblewrap or its child.
pub(in crate::command) fn members(bwrap: Pid) -> io::Result<Vec<Pid>> {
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
pub(crate) fn status(network: bool) -> Result<String, String> {
    let here = std::env::current_dir().unwrap_or_default();
    status_outside(network, &here)
}

/// [`status`] for the question whether you trust `folder`, which never
/// runs a `bwrap` inside it before you answer.
pub(crate) fn status_outside(network: bool, folder: &Path) -> Result<String, String> {
    let path = std::env::var_os("PATH");
    let here = std::env::current_dir().unwrap_or_default();
    status_in(path.as_deref(), &[&here, folder], network)
}

/// [`status`] with `path` as the `PATH`, never running a `bwrap` inside
/// any of the `outside` places, as a session there wouldn't.
pub(super) fn status_in(
    path: Option<&OsStr>,
    outside: &[&Path],
    network: bool,
) -> Result<String, String> {
    status_line(network, |temp| {
        let mut sandbox = Sandbox::find(path, temp, temp, &[], network)?;
        let outside: Vec<PathBuf> = outside.iter().map(|place| real(place)).collect();
        let outside: Vec<&Path> = outside.iter().map(PathBuf::as_path).chain([temp]).collect();
        sandbox.launcher = launcher(path, &outside)?;
        sandbox.probe()
    })
}
