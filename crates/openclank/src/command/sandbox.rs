//! The sandbox auto's commands run in: bubblewrap on Linux, Seatbelt
//! on macOS, Microsoft's MXC process container on Windows. Everything is read-only but the workspace and the session's temp
//! directory, and within those the workspace's `.git` and `.openclank` and
//! OpenClank's own files stay read-only, so a Git command that writes `.git`
//! has to run outside. A command doesn't run when the path to one of these
//! goes through a link inside the writable places, which a command could
//! change. Where the workspace has no `.git`, the first launch, auto's
//! start, makes an empty one, which stays until the last sandbox on the
//! workspace ends, so a command can't make one. Commands reach no network
//! unless your configuration shares yours, and no other program's socket
//! either way.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::iter;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use openclank_core::hash::ContentHash;
use openclank_core::workspace::plain;

use super::temp::TempDir;
use crate::paths;

#[cfg(target_os = "linux")]
mod bubblewrap;
#[cfg(windows)]
mod mxc;
#[cfg(target_os = "macos")]
mod seatbelt;
#[cfg(target_os = "linux")]
mod seccomp;

#[cfg(target_os = "linux")]
pub(in crate::command) use bubblewrap::members;
#[cfg(target_os = "linux")]
pub(crate) use bubblewrap::{status, status_outside};
#[cfg(windows)]
pub(crate) use mxc::{launched, status};
#[cfg(target_os = "macos")]
pub(crate) use seatbelt::status;

/// [`status`] for the question whether you trust `folder`. Seatbelt's and
/// MXC's probes run programs at fixed system paths, which nothing in a
/// folder can stand in for.
#[cfg(not(target_os = "linux"))]
pub(crate) fn status_outside(network: bool, _folder: &Path) -> Result<String, String> {
    status(network)
}

/// The sandbox for one workspace: the launcher found for it, and the two
/// places its commands may write, links followed.
pub(crate) struct Sandbox {
    launcher: PathBuf,
    workspace: PathBuf,
    temp: PathBuf,
    /// OpenClank's configuration and data directories and the files linked
    /// into them, as written.
    own: Vec<PathBuf>,
    /// Whether commands share your network, as your configuration or the
    /// `/config` panel says.
    network: Arc<AtomicBool>,
    #[cfg(target_os = "linux")]
    filter: Vec<u8>,
    /// The drives commands read, as their roots: those ready when the
    /// session started whose file systems keep permissions.
    #[cfg(windows)]
    drives: Vec<String>,
    /// The trusted Dev Drives among `drives`, which a failed probe names.
    #[cfg(windows)]
    dev_drives: Vec<String>,
    /// A shared lock on the workspace's file in OpenClank's data directory,
    /// held while the sandbox lasts; without it the empty `.git` stays.
    lock: Option<File>,
}

/// Why a command didn't run in the sandbox.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NotRun {
    /// A protected folder is reached through `link`, inside a writable
    /// place, so a command could point it elsewhere.
    #[error(
        "Not run: the sandbox can't protect `{}`, because `{}` is a link a command could change. Replace the link with what it points to, or use another mode or auto (no sandbox).",
        path.display(),
        link.display()
    )]
    Linked { path: PathBuf, link: PathBuf },
    /// One of OpenClank's own files is a link to `target`, inside a writable
    /// place, where nothing is yet to keep read-only.
    #[error(
        "Not run: the sandbox can't protect `{}`, because it links to `{}`, which doesn't exist and a command could make. Make that file or remove the link, or use another mode or auto (no sandbox).",
        path.display(),
        target.display()
    )]
    Missing { path: PathBuf, target: PathBuf },
    /// The empty `.git` couldn't be made, for a reason a command could undo.
    #[error(
        "The sandbox can't make an empty `{}`, which keeps commands from making a repository there ({error}). Make the folder writable for you, or use another mode.",
        path.display()
    )]
    NoGit { path: PathBuf, error: io::Error },
    #[cfg(target_os = "linux")]
    #[error("the sandbox could not take its socket filter: {0}")]
    Filter(#[from] io::Error),
    /// A protected path sits below `folder`, inside a writable place,
    /// which a command could rename, and MXC can't stop that alone.
    #[cfg(windows)]
    #[error(
        "Not run: the sandbox can't keep `{}` in place, because a command could rename `{}` above it. Move what it names out of the workspace, or use another mode or auto (no sandbox).",
        path.display(),
        folder.display()
    )]
    Movable { path: PathBuf, folder: PathBuf },
    #[cfg(windows)]
    #[error(
        "Not run: MXC takes only Unicode paths, and `{}` isn't one. Use another mode or auto (no sandbox).",
        .0.display()
    )]
    Unicode(PathBuf),
    #[cfg(windows)]
    #[error("Not run: the sandbox's request couldn't be written: {0}")]
    Request(String),
}

impl NotRun {
    /// Why, without saying first that a command didn't run.
    fn reason(&self) -> String {
        let said = self.to_string();
        said.strip_prefix("Not run: ").unwrap_or(&said).to_owned()
    }
}

/// Why commands can't run in the sandbox here.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unavailable {
    #[cfg(target_os = "linux")]
    #[error("bubblewrap isn't installed")]
    Missing,
    #[cfg(target_os = "linux")]
    #[error(
        "this system stops bubblewrap creating a user namespace (Ubuntu's AppArmor restriction, or a container)"
    )]
    Namespaces,
    #[cfg(target_os = "linux")]
    #[error("bubblewrap at {} failed: {message}", bwrap.display())]
    Failed { bwrap: PathBuf, message: String },
    #[cfg(target_os = "linux")]
    #[error("the sandbox has no socket filter for this processor")]
    Processor,
    #[cfg(target_os = "macos")]
    #[error("Seatbelt failed: {0}")]
    Seatbelt(String),
    #[cfg(windows)]
    #[error(
        "this Windows has no MXC sandbox ({0}); it needs Windows 11 24H2 build 26100.9278 or 25H2 build 26200.9278, or later"
    )]
    NoMxc(String),
    #[cfg(windows)]
    #[error("MXC failed: {0}")]
    Mxc(String),
    /// Windows refused a container that reads the trusted Dev Drives named,
    /// by their letters and colons.
    #[cfg(windows)]
    #[error("Windows refused to sandbox commands that can read the Dev Drive {0}")]
    DevDrive(String),
    #[cfg(windows)]
    #[error("OpenClank runs from {}, where a command could replace it", .0.display())]
    Replaceable(PathBuf),
    #[error(transparent)]
    NotRun(#[from] NotRun),
}

impl Unavailable {
    /// What you can do so that switching to auto again finds the
    /// sandbox; `None` when there's nothing.
    const fn fix(&self) -> Option<&'static str> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Missing => Some(
                "Install your distribution's bubblewrap package (with apt: sudo apt install bubblewrap)",
            ),
            #[cfg(target_os = "linux")]
            Self::Namespaces => Some("See https://openclank.ai/docs/sandbox for the fix"),
            #[cfg(target_os = "linux")]
            Self::Failed { .. } | Self::Processor => None,
            #[cfg(target_os = "macos")]
            Self::Seatbelt(_) => None,
            #[cfg(windows)]
            Self::NoMxc(_) => Some("Update Windows"),
            #[cfg(windows)]
            Self::Replaceable(_) => Some("Run it from outside the workspace"),
            #[cfg(windows)]
            Self::Mxc(_) | Self::DevDrive(_) => None,
            Self::NotRun(_) => None,
        }
    }
}

impl Sandbox {
    /// Has commands share your network while `network`, which its owner
    /// goes on setting, says.
    pub(in crate::command) fn share_network(&mut self, network: Arc<AtomicBool>) {
        self.network = network;
    }

    /// Shares the workspace's lock in `folder`, OpenClank's data directory,
    /// with any other sandbox on it, so only the last removes the `.git`.
    pub(in crate::command) fn share_lock(&mut self, folder: &Path) {
        let name = ContentHash::of(self.workspace.as_os_str().as_encoded_bytes());
        let path = folder.join("locks").join(format!("{}.lock", name.as_str()));
        self.lock = fs::create_dir_all(folder.join("locks"))
            // Windows locks only a file open for reading or writing.
            .and_then(|()| {
                File::options()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&path)
            })
            .and_then(|file| file.lock_shared().map(|()| file))
            .ok();
    }

    /// Whether commands share your network now.
    fn network(&self) -> bool {
        self.network.load(Ordering::Relaxed)
    }

    /// The folders between each of `protected` and the writable place that
    /// holds it, which a command mustn't rename or remove, since that would
    /// move the protected path away and let a writable one take its place.
    fn pinned<'a>(&self, protected: &'a [PathBuf]) -> BTreeSet<&'a Path> {
        protected
            .iter()
            .flat_map(|path| {
                let place = self.place(path);
                path.ancestors()
                    .take_while(move |folder| Some(*folder) != place)
                    .skip(1)
            })
            .collect()
    }

    /// What stays read-only within the writable places, as far as it
    /// exists: the workspace's `.git` and the directory a `.git` file there
    /// names, its `.openclank`, and OpenClank's own directories and files,
    /// each where [`Sandbox::follow`] leads. A missing `.git` is first made
    /// as an empty folder, so that no command can make a repository there.
    ///
    /// # Errors
    ///
    /// As [`Sandbox::follow`], [`NotRun::Missing`] for a link to a file a
    /// command could make, and [`NotRun::NoGit`].
    fn protected(&self) -> Result<Vec<PathBuf>, NotRun> {
        let git = self.workspace.join(".git");
        // Git takes an empty `.git` for no repository.
        stood_in(fs::create_dir(&git), &git)?;
        self.found()
    }

    /// What of [`Sandbox::protected`] is there now, making nothing.
    fn found(&self) -> Result<Vec<PathBuf>, NotRun> {
        let (git, project) = (
            self.workspace.join(".git"),
            self.workspace.join(".openclank"),
        );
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
                Some(self.workspace.join(os_str(named)?))
            });
        let mut protected = Vec::new();
        for path in iter::once(&git)
            .chain(&named)
            .chain([&project])
            .chain(&self.own)
        {
            if let Some(real) = self.follow(path)? {
                if self.place(&real).is_some() {
                    protected.push(real);
                }
            } else if path.is_symlink()
                && let Some(target) = paths::real(path)
                && self.place(&target).is_some()
            {
                return Err(NotRun::Missing {
                    path: path.clone(),
                    target: plain(&target),
                });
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
                // As the filesystem spells it, since macOS's volumes find a
                // name in any case and a writable place is compared by its
                // spelling. With no link on the way, nothing else changes.
                real = fs::canonicalize(&next).unwrap_or(next);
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

impl Drop for Sandbox {
    /// Removes the workspace's `.git` if it is an empty folder and no other
    /// sandbox shares the lock; every command borrows its sandbox while it
    /// runs, so none is left to lose it.
    fn drop(&mut self) {
        let git = self.workspace.join(".git");
        // Not through a link, which Windows would remove in its place.
        if let Some(lock) = self.lock.take()
            && lock.unlock().is_ok()
            && lock.try_lock().is_ok()
            && fs::symlink_metadata(&git).is_ok_and(|found| found.is_dir())
        {
            fs::remove_dir(git).ok();
        }
    }
}

/// Whether a command may run once making the empty `.git` gave `made`: not
/// when a command could undo why it failed.
fn stood_in(made: io::Result<()>, git: &Path) -> Result<(), NotRun> {
    made.or_else(|error| match error.kind() {
        io::ErrorKind::AlreadyExists | io::ErrorKind::ReadOnlyFilesystem => Ok(()),
        _ => Err(NotRun::NoGit {
            path: git.to_owned(),
            error,
        }),
    })
}

/// The path a `.git` file names, from its bytes.
#[cfg(unix)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the same signature as on Windows, where the bytes may not be UTF-8"
)]
fn os_str(bytes: &[u8]) -> Option<&OsStr> {
    Some(std::os::unix::ffi::OsStrExt::from_bytes(bytes))
}

/// The path a `.git` file names, from its bytes, which Git for Windows
/// writes as UTF-8.
#[cfg(windows)]
fn os_str(bytes: &[u8]) -> Option<&OsStr> {
    std::str::from_utf8(bytes).ok().map(OsStr::new)
}

/// The parts of `path`, last first, `.` left out and its root one part:
/// `/`, or on Windows a drive's or a share's with its prefix, as `C:\`,
/// which alone has no metadata to follow.
fn parts(path: &Path) -> Vec<OsString> {
    let is_root = |part: &Component<'_>| matches!(part, Component::Prefix(_) | Component::RootDir);
    let root: PathBuf = path.components().take_while(is_root).collect();
    let rest = path
        .components()
        .skip_while(is_root)
        .filter(|part| *part != Component::CurDir)
        .map(|part| part.as_os_str().to_owned());
    let mut parts: Vec<OsString> = iter::once(root.into_os_string())
        .filter(|root| !root.is_empty())
        .chain(rest)
        .collect();
    parts.reverse();
    parts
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

/// `doctor`'s line on the sandbox, with the `network` or without, from what
/// `tried` says of a command run in it in an empty temp directory: the line
/// that it works, or the error that it's unavailable and what to do.
fn status_line(
    network: bool,
    tried: impl FnOnce(&Path) -> Result<String, Unavailable>,
) -> Result<String, String> {
    let temp = TempDir::create().map_err(|error| {
        format!("unavailable: no temp directory to try it in: {error}. {ONLY_UNSANDBOXED}")
    })?;
    match tried(temp.path()) {
        Ok(works) if network => Ok(format!("works: {works}, with network")),
        Ok(works) => Ok(format!("works: {works}")),
        Err(error) => Err(unavailable(&error)),
    }
}

/// [`status`], or what of `workspace` or `own`, OpenClank's own directories
/// and files, keeps the sandbox from starting there. It writes nothing in
/// the workspace.
pub(crate) fn status_here(
    network: bool,
    workspace: &Path,
    own: &[PathBuf],
) -> Result<String, String> {
    let works = status(network)?;
    let path = std::env::var_os("PATH");
    // It runs nothing, so it needs no temp directory of its own.
    let found = Sandbox::find(path.as_deref(), workspace, workspace, own, network)
        .and_then(|sandbox| sandbox.found().map_err(Into::into));
    match found {
        // Where a missing `.git` couldn't be made, only making it would tell.
        Ok(_) => Ok(works),
        Err(Unavailable::NotRun(why)) => Err(not_here(&works, &why.reason())),
        Err(error) => Err(unavailable(&error)),
    }
}

/// `doctor`'s line where the sandbox `works` but auto is refused, for the
/// reason `why`.
pub(super) fn not_here(works: &str, why: &str) -> String {
    format!("{works}, but not here: {why}")
}

/// What auto needs where nothing can be done for the sandbox.
const ONLY_UNSANDBOXED: &str = "Auto mode runs here only without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions";

/// How `doctor` and auto say that the sandbox can't run, and what to
/// do: fix it and switch to auto again, which looks for the sandbox
/// anew, or run auto without it.
pub(crate) fn unavailable(error: &Unavailable) -> String {
    match error.fix() {
        Some(fix) => format!(
            "unavailable: {error}. {fix}, then switch to auto again; or run auto without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions"
        ),
        None => format!("unavailable: {error}. {ONLY_UNSANDBOXED}"),
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests;
