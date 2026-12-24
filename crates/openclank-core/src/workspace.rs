//! The workspace is the directory a session starts in, with the session's
//! temp directory, where sandboxed commands write. Every path a file tool
//! receives is resolved against the start directory with links followed, and
//! the same checks apply to every tool: whether the path lies inside the
//! workspace, whether a secret exclusion names it, and whether it is
//! protected from writes.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use crate::permissions::Exclusions;

/// The directory a session works in, its temp directory, the Git
/// repository around it, and where OpenClank keeps its own configuration
/// and data.
#[derive(Clone, Debug)]
pub struct Workspace {
    root: PathBuf,
    /// The session's temp directory, links resolved; part of the workspace.
    temp: Option<PathBuf>,
    /// The top of the Git working tree around the workspace: the nearest
    /// directory holding a `.git`.
    git_root: Option<PathBuf>,
    /// Why a `.git` around the workspace could not be read, which leaves
    /// the workspace without a repository.
    unreadable_git: Option<String>,
    /// OpenClank's own directories and files, links resolved.
    own: Vec<PathBuf>,
    names: Names,
}

/// How the workspace compares the names the tools never write, as the
/// file system it's on does by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Names {
    /// Exactly, as Linux's file systems do.
    #[default]
    Exact,
    /// In any case, as macOS's default volumes do.
    AnyCase,
    /// In any case, and without trailing dots and spaces or a `:stream`
    /// after a name, as Windows reads one.
    Windows,
}

impl Names {
    /// Whether `name` opens the file `other` does in the same directory.
    fn same(self, name: &OsStr, other: &OsStr) -> bool {
        let (name, other) = (name.to_string_lossy(), other.to_string_lossy());
        match self {
            Self::Exact => name == other,
            Self::AnyCase => name.eq_ignore_ascii_case(&other),
            Self::Windows => windows_name(&name).eq_ignore_ascii_case(windows_name(&other)),
        }
    }

    /// Whether `path` is `dir` or inside it. A path that doesn't exist yet
    /// keeps the spelling it was given, so each name is compared.
    fn within(self, path: &Path, dir: &Path) -> bool {
        let mut names = path.components();
        dir.components().all(|part| {
            names
                .next()
                .is_some_and(|name| self.same(name.as_os_str(), part.as_os_str()))
        })
    }
}

/// A path a tool call names, resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    requested: PathBuf,
    path: PathBuf,
    shown: String,
    inside: bool,
}

impl Workspace {
    /// Opens the workspace at `start`, finding the Git repository around it;
    /// a `.git` that cannot be read leaves it without one, which
    /// [`Workspace::unreadable_git`] says. `own` lists OpenClank's
    /// configuration and data directories and the files linked into them,
    /// which the tools never write.
    ///
    /// # Errors
    ///
    /// Returns the error of a `start` or an `own` path that cannot be
    /// resolved.
    pub fn open(start: &Path, own: &[PathBuf]) -> io::Result<Self> {
        let root = fs::canonicalize(start)?;
        let (git_root, unreadable_git) = match git_root(&root) {
            Ok(git_root) => (git_root, None),
            Err(error) => (None, Some(error.to_string())),
        };
        let own = own
            .iter()
            .map(|path| resolve(path))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            root,
            temp: None,
            git_root,
            unreadable_git,
            own,
            names: Names::Exact,
        })
    }

    /// The workspace comparing the names the tools never write as `names`
    /// says.
    #[must_use]
    pub const fn with_names(mut self, names: Names) -> Self {
        self.names = names;
        self
    }

    /// Why a `.git` around the workspace could not be read, so that the
    /// session works without a repository.
    #[must_use]
    pub fn unreadable_git(&self) -> Option<&str> {
        self.unreadable_git.as_deref()
    }

    /// Makes `temp`, the session's temp directory, part of the workspace.
    ///
    /// # Errors
    ///
    /// Returns the error of a `temp` that cannot be resolved.
    pub fn add_temp(&mut self, temp: &Path) -> io::Result<()> {
        self.temp = Some(fs::canonicalize(temp)?);
        Ok(())
    }

    /// The directory the session started in, with links resolved.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The top of the Git working tree the workspace lies in, if any.
    #[must_use]
    pub fn git_root(&self) -> Option<&Path> {
        self.git_root.as_deref()
    }

    /// The project the workspace belongs to: its Git root, or else the
    /// workspace itself.
    #[must_use]
    pub fn project_root(&self) -> &Path {
        self.git_root().unwrap_or(&self.root)
    }

    /// Resolves `requested`, relative to the workspace unless absolute. A
    /// path that does not exist yet resolves through its deepest existing
    /// ancestor.
    ///
    /// # Errors
    ///
    /// Returns the error of an ancestor that cannot be resolved.
    pub fn locate(&self, requested: &str) -> io::Result<Location> {
        let requested = Path::new(requested);
        let path = resolve(&self.root.join(requested))?;
        let inside = path.starts_with(&self.root)
            || self
                .temp
                .as_ref()
                .is_some_and(|temp| path.starts_with(temp));
        let shown = match path.strip_prefix(&self.root) {
            Ok(relative) if relative.as_os_str().is_empty() => ".".to_owned(),
            Ok(relative) => relative.display().to_string(),
            Err(_) => plain(&path).display().to_string(),
        };
        Ok(Location {
            requested: requested.to_owned(),
            path,
            shown,
            inside,
        })
    }

    /// Whether a built-in or configured secret exclusion names `location`,
    /// as requested or as resolved.
    #[must_use]
    pub fn is_excluded(&self, location: &Location, exclusions: &Exclusions) -> bool {
        exclusions.excludes(&self.root.join(&location.requested))
            || exclusions.excludes(&location.path)
    }

    /// Whether `location` is somewhere the tools never write: inside any
    /// `.git`, any `.openclank/config.toml`, or OpenClank's own directories
    /// and files.
    #[must_use]
    pub fn is_protected(&self, location: &Location) -> bool {
        [location.requested.as_path(), location.path.as_path()]
            .into_iter()
            .any(|path| protected_name(path, self.names))
            || self
                .own
                .iter()
                .any(|own| self.names.within(&location.path, own))
    }

    /// Whether one of OpenClank's own directories or files is at `location`
    /// or below it, so that moving or copying onto it could replace that.
    #[must_use]
    pub fn holds_own(&self, location: &Location) -> bool {
        self.own
            .iter()
            .any(|own| self.names.within(own, &location.path))
    }
}

impl Location {
    /// Absolute, with every existing link resolved.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Relative to the start directory when inside it, absolute otherwise:
    /// how results and records name the path.
    #[must_use]
    pub fn shown(&self) -> &str {
        &self.shown
    }

    /// Whether the path lies inside the workspace: the start directory or
    /// the session's temp directory.
    #[must_use]
    pub const fn inside(&self) -> bool {
        self.inside
    }

    /// The directory a "yes for this session" covers: the path's parent, or
    /// the path when it is a directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        if self.path.is_dir() {
            &self.path
        } else {
            self.path.parent().unwrap_or(&self.path)
        }
    }
}

/// The nearest directory at or above `start` that holds a repository.
fn git_root(start: &Path) -> io::Result<Option<PathBuf>> {
    for dir in start.ancestors() {
        if holds_repository(dir)? {
            return Ok(Some(dir.to_owned()));
        }
    }
    Ok(None)
}

/// Whether `dir` holds a repository of its own: a `.git` file, as a linked
/// worktree has, or a `.git` directory with a `HEAD`, which, as to Git, the
/// sandbox's empty one isn't.
///
/// # Errors
///
/// Returns why the `.git` there couldn't be read.
pub fn holds_repository(dir: &Path) -> io::Result<bool> {
    let git = dir.join(".git");
    match fs::metadata(&git) {
        Ok(found) => Ok(!found.is_dir() || git.join("HEAD").try_exists()?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The most a `.git` file or a `HEAD` read for the branch may hold, in bytes.
const MAX_HEAD_BYTES: u64 = 4096;

/// The branch checked out in the Git working tree at `git_root`, or the
/// first seven characters of its commit when detached; none when its
/// `HEAD` can't be read.
#[must_use]
pub fn branch(git_root: &Path) -> Option<String> {
    let dot_git = git_root.join(".git");
    let dir = if fs::metadata(&dot_git).ok()?.is_dir() {
        dot_git
    } else {
        // A linked worktree's `.git` is a file naming its Git directory.
        let file = small_file(&dot_git)?;
        git_root.join(file.strip_prefix("gitdir:")?.trim())
    };
    let head = small_file(&dir.join("HEAD"))?;
    let head = head.trim();
    if let Some(name) = head.strip_prefix("ref: refs/heads/") {
        return Some(name.to_owned());
    }
    let detached = head.len() >= 7 && head.bytes().all(|byte| byte.is_ascii_hexdigit());
    detached.then(|| head[..7].to_owned())
}

/// The text of `path` when it is a regular file of at most
/// [`MAX_HEAD_BYTES`]: a command may have made it a pipe, which a read
/// would wait on, or a large file.
fn small_file(path: &Path) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_HEAD_BYTES {
        return None;
    }
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(MAX_HEAD_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// `path` made absolute with links resolved, through its deepest existing
/// ancestor when it does not exist.
///
/// # Errors
///
/// Returns the error of an ancestor that cannot be resolved.
pub fn resolve(path: &Path) -> io::Result<PathBuf> {
    let mut missing = Vec::new();
    let mut existing = path;
    loop {
        match fs::canonicalize(existing) {
            Ok(found) => {
                return Ok(missing
                    .iter()
                    .rev()
                    .fold(found, |path, name| path.join(name)));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
                    return Err(error);
                };
                missing.push(name);
                existing = parent;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Whether `path` names a `.git` or an `.openclank/config.toml`, compared
/// as `names` says.
fn protected_name(path: &Path, names: Names) -> bool {
    let mut after_openclank = false;
    path.components().any(|component| {
        let Component::Normal(name) = component else {
            return false;
        };
        let same = |reserved: &str| names.same(name, OsStr::new(reserved));
        let protected = same(".git") || (after_openclank && same("config.toml"));
        after_openclank = same(".openclank");
        protected
    })
}

/// The name of the file `name` opens on Windows: up to its first `:`,
/// without trailing dots and spaces.
fn windows_name(name: &str) -> &str {
    name.split(':')
        .next()
        .unwrap_or(name)
        .trim_end_matches(['.', ' '])
}

/// `path` without the `\\?\` prefix a resolved path has on Windows, as you
/// would type it and as `git` takes it; any other path as it is.
#[must_use]
pub fn plain(path: &Path) -> PathBuf {
    let shown = path.as_os_str().to_string_lossy();
    match shown.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        Some(rest) => rest.strip_prefix(r"UNC\").map_or_else(
            || path.to_owned(),
            |share| PathBuf::from(format!(r"\\{share}")),
        ),
        None => path.to_owned(),
    }
}

#[expect(
    missing_docs,
    reason = "plain data: the names of the changes and their kinds carry the meaning"
)]
pub mod changes;
mod entries;
mod git;

#[cfg(test)]
mod tests;
