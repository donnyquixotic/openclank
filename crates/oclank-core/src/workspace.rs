//! The workspace is the directory a session starts in. Every path a file tool
//! receives is resolved against it with links followed, and the same checks
//! apply to every tool: whether the path lies inside the workspace, whether a
//! secret exclusion names it, and whether it is protected from writes.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::permissions::Exclusions;

/// The directory a session works in, the Git repository around it, and the
/// directories OpenClank keeps its own configuration and data in.
#[derive(Clone, Debug)]
pub struct Workspace {
    root: PathBuf,
    git: Option<GitLayout>,
    /// Why a `.git` around the workspace could not be read, which leaves
    /// the workspace without a repository.
    unreadable_git: Option<String>,
    own: Vec<PathBuf>,
}

/// The Git repository a workspace lies in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitLayout {
    /// The top of the working tree, the directory holding `.git`.
    pub root: PathBuf,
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
    /// configuration and data directories, which the tools never write.
    ///
    /// # Errors
    ///
    /// Returns the error of a `start` or an `own` directory that cannot be
    /// resolved.
    pub fn open(start: &Path, own: &[PathBuf]) -> io::Result<Self> {
        let root = fs::canonicalize(start)?;
        let (git, unreadable_git) = match GitLayout::find(&root) {
            Ok(git) => (git, None),
            Err(error) => (None, Some(error.to_string())),
        };
        let own = own
            .iter()
            .map(|dir| resolve(dir))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            root,
            git,
            unreadable_git,
            own,
        })
    }

    /// Why a `.git` around the workspace could not be read, so that the
    /// session works without a repository.
    #[must_use]
    pub fn unreadable_git(&self) -> Option<&str> {
        self.unreadable_git.as_deref()
    }

    /// The directory the session started in, with links resolved.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The repository the workspace lies in, if any.
    #[must_use]
    pub const fn git(&self) -> Option<&GitLayout> {
        self.git.as_ref()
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
        let inside = path.starts_with(&self.root);
        let shown = match path.strip_prefix(&self.root) {
            Ok(relative) if relative.as_os_str().is_empty() => ".".to_owned(),
            Ok(relative) => relative.display().to_string(),
            Err(_) => path.display().to_string(),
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
    /// `.git`, any `.oclank/config.toml`, or OpenClank's own directories.
    #[must_use]
    pub fn is_protected(&self, location: &Location) -> bool {
        [location.requested.as_path(), location.path.as_path()]
            .into_iter()
            .any(protected_name)
            || self.own.iter().any(|dir| location.path.starts_with(dir))
    }
}

impl Location {
    /// Absolute, with every existing link resolved.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Relative to the workspace when inside it, absolute otherwise: how
    /// results and records name the path.
    #[must_use]
    pub fn shown(&self) -> &str {
        &self.shown
    }

    /// Whether the path lies inside the workspace.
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

impl GitLayout {
    /// Finds the nearest directory at or above `start` that holds a `.git`,
    /// a directory or a file as a linked worktree has.
    fn find(start: &Path) -> io::Result<Option<Self>> {
        for dir in start.ancestors() {
            match fs::metadata(dir.join(".git")) {
                Ok(_) => {
                    return Ok(Some(Self {
                        root: dir.to_owned(),
                    }));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
}

/// `path` made absolute with links resolved, through its deepest existing
/// ancestor when it does not exist.
fn resolve(path: &Path) -> io::Result<PathBuf> {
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

fn protected_name(path: &Path) -> bool {
    let mut names = path.components().filter_map(|component| match component {
        Component::Normal(name) => Some(name),
        _ => None,
    });
    let mut previous = None;
    names.any(|name| {
        let config = previous == Some(".oclank") && name == "config.toml";
        previous = name.to_str();
        name == ".git" || config
    })
}

#[cfg(test)]
mod tests;
