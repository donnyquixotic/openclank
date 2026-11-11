//! Scope discovery selects source paths independently from native file-tool availability.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oclank_core::record::{
    GitDirectories, IdentityPathError, MAX_IDENTITY_PATH_BYTES, NewSession, SessionId,
};
use oclank_core::redact::{Redactor, WITHHELD_MESSAGE, presentation_withheld};

use crate::filesystem::identity::discovery::{DiscoveryError, RepositoryDiscovery};
use crate::filesystem::identity::metadata::LocatorError;
use crate::filesystem::identity::{DirectoryIdentity, IdentityError};

/// Native selections are retained only for constructing the session's file context.
pub(crate) enum Selection {
    Repository(RepositoryDiscovery),
    Plain(Arc<DirectoryIdentity>),
    Unbound {
        invocation: String,
        reason: Unavailable,
    },
}

/// Only bound scopes select repository and Project sources.
#[derive(Clone)]
pub(crate) enum Binding {
    Repository {
        repository: String,
        worktree: String,
        git: GitDirectories,
    },
    Plain(String),
    Unbound(String),
}

/// A notice describes tool availability without making its scope a new source of authority.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unavailable {
    #[error("{} is not a usable Git repository ({cause}). Fix or remove it, or start elsewhere", marker.display())]
    Marker {
        marker: PathBuf,
        cause: DiscoveryError,
    },
    #[error("{} is a bare repository. Start in a worktree", .0.display())]
    Bare(PathBuf),
    #[error("the working directory is a filesystem root. Start in a project directory")]
    Root,
    #[error("the data directory lies inside the repository or worktree")]
    DataInsideScope,
    #[error("the data directory will be created at session startup")]
    DataMissing,
    #[error("native repository discovery is unsupported on this platform")]
    Unsupported,
    #[error("{0}")]
    Native(String),
}

impl Unavailable {
    /// Screens the raw diagnostic before escaping characters that can control a terminal.
    pub(crate) fn notice(&self, redactor: &Redactor) -> String {
        let raw = self.to_string();
        if presentation_withheld(redactor, &raw) {
            WITHHELD_MESSAGE.to_owned()
        } else {
            raw.escape_debug().to_string()
        }
    }
}

/// A fresh Header cannot persist an unrepresentable invocation identity.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ScopeError {
    #[error("the invocation directory: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Identity(#[from] IdentityPathError),
    #[error(transparent)]
    Locator(#[from] LocatorError),
    #[error("the data directory: {0}")]
    DataDirectory(io::Error),
}

impl Selection {
    /// Discovers one fixed source scope without reading policies or creating directories.
    pub(crate) fn discover(cwd: &Path, data: &Path) -> Result<Self, ScopeError> {
        let canonical = fs::canonicalize(cwd)?;
        let discovery = RepositoryDiscovery::open(&canonical);
        Self::selected(&canonical, data, discovery)
    }

    fn selected(
        cwd: &Path,
        data: &Path,
        discovery: Result<RepositoryDiscovery, DiscoveryError>,
    ) -> Result<Self, ScopeError> {
        let canonical = cwd;
        let invocation = canonical.to_str().ok_or(IdentityPathError)?;
        if invocation.is_empty()
            || invocation.len() > MAX_IDENTITY_PATH_BYTES
            || invocation.contains(['\0', '\r', '\n'])
        {
            return Err(IdentityPathError.into());
        }
        let unbound = |reason| Self::Unbound {
            invocation: invocation.to_owned(),
            reason,
        };
        match discovery {
            Ok(discovery) => {
                let data = data_location(data).map_err(ScopeError::DataDirectory)?;
                if data.starts_with(discovery.repository().recorded_path())
                    || data.starts_with(discovery.worktree().recorded_path())
                {
                    return Ok(unbound(Unavailable::DataInsideScope));
                }
                Ok(Self::Repository(discovery))
            }
            Err(DiscoveryError::NoRepository) => match bare(canonical) {
                Ok(Some(root)) => Ok(unbound(Unavailable::Bare(root))),
                Ok(None) => Ok(match DirectoryIdentity::open(canonical) {
                    Ok(root) => Self::Plain(root),
                    Err(error) => unbound(Unavailable::Native(error.to_string())),
                }),
                Err(error) => Ok(unbound(Unavailable::Native(error.to_string()))),
            },
            Err(DiscoveryError::Identity(IdentityError::UnsupportedNativeIdentity)) => {
                Ok(unbound(Unavailable::Unsupported))
            }
            Err(cause) => {
                let marker = canonical
                    .ancestors()
                    .map(|dir| dir.join(".git"))
                    .find(|path| fs::symlink_metadata(path).is_ok())
                    .unwrap_or_else(|| cwd.to_path_buf());
                Ok(unbound(Unavailable::Marker { marker, cause }))
            }
        }
    }

    /// Screens original locator spellings before canonical aliases can erase a credential.
    pub(crate) fn credential_in_locators(&self, redactor: &Redactor) -> Result<bool, ScopeError> {
        if let Self::Repository(discovery) = self {
            if redactor.finds_credential(discovery.invocation().recorded_path()) {
                return Ok(true);
            }
            for locator in discovery.locators() {
                if redactor.finds_credential_bytes(locator.target()?.as_os_str().as_encoded_bytes())
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Copies represented scope values for source selection and the first Header.
    pub(crate) fn binding(&self) -> Result<Binding, IdentityPathError> {
        Ok(match self {
            Self::Repository(discovery) => Binding::Repository {
                repository: discovery.repository().recorded_path().to_owned(),
                worktree: discovery.worktree().recorded_path().to_owned(),
                git: GitDirectories::new(
                    discovery.git().recorded_path().to_owned(),
                    discovery.common().recorded_path().to_owned(),
                )?,
            },
            Self::Plain(root) => Binding::Plain(root.recorded_path().to_owned()),
            Self::Unbound { invocation, .. } => Binding::Unbound(invocation.clone()),
        })
    }
}

fn data_location(data: &Path) -> io::Result<PathBuf> {
    // A trailing separator would follow the final symlink instead of inspecting its entry.
    let data: PathBuf = std::path::absolute(data)?.components().collect();
    for ancestor in data.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => {
                let parent = fs::canonicalize(ancestor)?;
                if !fs::metadata(&parent)?.is_dir() {
                    return Err(io::Error::from(io::ErrorKind::NotADirectory));
                }
                let suffix = data.strip_prefix(ancestor).map_err(io::Error::other)?;
                if suffix
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "an unresolved data path contains '..'",
                    ));
                }
                return Ok(parent.join(suffix));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::from(io::ErrorKind::NotFound))
}

impl Binding {
    /// Borrows only the paths of a selected source scope, including a plain directory's own key.
    pub(crate) fn sources(&self) -> Option<crate::policy_sources::Scope<'_>> {
        match self {
            Self::Repository {
                repository,
                worktree,
                ..
            } => Some(crate::policy_sources::Scope {
                repository,
                worktree,
            }),
            Self::Plain(root) => Some(crate::policy_sources::Scope {
                repository: root,
                worktree: root,
            }),
            Self::Unbound(_) => None,
        }
    }

    /// Every selected identity is screened before any baseline or record is written.
    pub(crate) fn identities(&self) -> Vec<&str> {
        match self {
            Self::Repository {
                repository,
                worktree,
                git,
            } => vec![repository, worktree, git.git_dir(), git.common_dir()],
            Self::Plain(root) | Self::Unbound(root) => vec![root],
        }
    }

    /// Transfers the fixed discovery result to the initial Header without rediscovery.
    pub(crate) fn session(self, id: SessionId) -> NewSession {
        let (repository, worktree, git) = match self {
            Self::Repository {
                repository,
                worktree,
                git,
            } => (repository, worktree, Some(git)),
            Self::Plain(root) | Self::Unbound(root) => (root.clone(), root, None),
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

fn bare(invocation: &Path) -> io::Result<Option<PathBuf>> {
    for ancestor in invocation.ancestors() {
        if metadata(&ancestor.join("HEAD"))?.is_some_and(|item| item.is_file())
            && metadata(&ancestor.join("objects"))?.is_some_and(|item| item.is_dir())
            && metadata(&ancestor.join("refs"))?.is_some_and(|item| item.is_dir())
        {
            return Ok(Some(ancestor.to_owned()));
        }
    }
    Ok(None)
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod tests;
