//! The session's workspace, and the binding its records, permission sources
//! and commands keep: the repository and working tree around the workspace,
//! or the workspace alone.

use std::io;
use std::path::{Path, PathBuf};

use oclank_core::record::{
    GitDirectories, IdentityPathError, MAX_IDENTITY_PATH_BYTES, NewSession, SessionId,
};
use oclank_core::workspace::Workspace;

/// Where a session works, as its records and permission sources name it.
#[derive(Clone)]
pub(crate) enum Binding {
    Repository {
        repository: String,
        worktree: String,
        git: GitDirectories,
    },
    Plain(String),
}

/// Why a workspace cannot be opened or recorded.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ScopeError {
    #[error("the working directory: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Identity(#[from] IdentityPathError),
}

/// Opens the workspace at `cwd`. The tools never write `own`, OpenClank's
/// configuration and data directories.
///
/// # Errors
///
/// Returns [`ScopeError`] for a directory or `.git` entry that cannot be
/// read, or a path the records cannot hold.
pub(crate) fn open(cwd: &Path, own: &[PathBuf]) -> Result<(Workspace, Binding), ScopeError> {
    let workspace = Workspace::open(cwd, own)?;
    let binding = Binding::of(&workspace)?;
    Ok((workspace, binding))
}

/// The binding of the workspace at `cwd`, for a caller that runs no tools.
///
/// # Errors
///
/// As [`open`].
pub(crate) fn bind(cwd: &Path) -> Result<Binding, ScopeError> {
    open(cwd, &[]).map(|(_, binding)| binding)
}

impl Binding {
    fn of(workspace: &Workspace) -> Result<Self, IdentityPathError> {
        Ok(match workspace.git() {
            Some(git) => Self::Repository {
                // Linked worktrees share one repository: the checkout that
                // holds the common `.git`.
                repository: recorded(git.common_dir.parent().unwrap_or(&git.root))?,
                worktree: recorded(&git.root)?,
                git: GitDirectories::new(recorded(&git.git_dir)?, recorded(&git.common_dir)?)?,
            },
            None => Self::Plain(recorded(workspace.root())?),
        })
    }

    /// The paths a permission source is selected by: the repository and the
    /// workspace, the same directory when there is no repository.
    pub(crate) fn sources(&self) -> crate::policy_sources::Scope<'_> {
        match self {
            Self::Repository {
                repository,
                worktree,
                ..
            } => crate::policy_sources::Scope {
                repository,
                worktree,
            },
            Self::Plain(root) => crate::policy_sources::Scope {
                repository: root,
                worktree: root,
            },
        }
    }

    /// Every path the records keep, which is screened before any is written.
    pub(crate) fn identities(&self) -> Vec<&str> {
        match self {
            Self::Repository {
                repository,
                worktree,
                git,
            } => vec![repository, worktree, git.git_dir(), git.common_dir()],
            Self::Plain(root) => vec![root],
        }
    }

    /// The first header of a new session in this binding.
    pub(crate) fn session(self, id: SessionId) -> NewSession {
        let (repository, worktree, git) = match self {
            Self::Repository {
                repository,
                worktree,
                git,
            } => (repository, worktree, Some(git)),
            Self::Plain(root) => (root.clone(), root, None),
        };
        NewSession {
            id,
            repository,
            worktree,
            git,
            branch: None,
            parent: None,
        }
    }
}

/// `path` as the records hold it: UTF-8, without line breaks or NUL, within
/// their bound.
fn recorded(path: &Path) -> Result<String, IdentityPathError> {
    let text = path.to_str().ok_or(IdentityPathError)?;
    if text.is_empty() || text.len() > MAX_IDENTITY_PATH_BYTES || text.contains(['\0', '\r', '\n'])
    {
        return Err(IdentityPathError);
    }
    Ok(text.to_owned())
}
