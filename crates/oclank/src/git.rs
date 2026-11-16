//! Recorded Git roots bind private audit arguments and configuration checks without rediscovery through
//! the worktree pointer. These checks grant no execution authority; transport, submodules, environment,
//! consent and the final native launch remain the caller's separate obligations.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::sync::Arc;

use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::metadata::{LocatorFile, LocatorKind, MetadataError};
use crate::repository::Binding;

mod config;
#[cfg(target_os = "linux")]
mod environment;
pub(crate) mod plan;
#[cfg(target_os = "linux")]
mod remote;

/// Why a recorded location or complete configuration cannot pass the private audit.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AuditError {
    #[error("Git requires a current repository binding")]
    Unbound,
    #[error("the recorded Git directory binding no longer matches")]
    Binding,
    #[error(transparent)]
    Identity(#[from] crate::filesystem::identity::IdentityError),
    #[error(transparent)]
    Metadata(#[from] MetadataError),
    #[error(transparent)]
    Locator(#[from] crate::filesystem::identity::metadata::LocatorError),
    #[error("Git configuration origin cannot be checked: {0}")]
    Origin(#[from] io::Error),
    #[error("Git configuration output is malformed or incomplete")]
    Malformed,
    #[error("Git configuration contains an unsupported scope")]
    UnsupportedScope,
    #[error("Git remote requires a nonempty URL in the audited configuration")]
    MissingRemoteUrl,
    #[error("Git configuration exceeds its audit byte limit")]
    TooLarge,
    #[error("Git configuration origin exceeds its provenance traversal bounds")]
    ProvenanceLimit,
    #[error("Git configuration key {0} is not permitted")]
    Key(String),
}

/// Held canonical locations for a current binding, independent of its writable `.git` pointer.
pub(crate) struct BoundGit {
    repository: Arc<DirectoryIdentity>,
    worktree: Arc<DirectoryIdentity>,
    git: Arc<DirectoryIdentity>,
    common: Arc<DirectoryIdentity>,
}

impl BoundGit {
    /// Opens current locations supplied by an already validated repository binding and association.
    /// Historical Header strings alone are not permission to construct a live invocation.
    ///
    /// # Errors
    /// Refuses unbound, noncanonical, changed or incompatible locations and common-directory locators.
    pub(crate) fn open(binding: &Binding) -> Result<Self, AuditError> {
        let Binding::Repository {
            repository,
            worktree,
            git,
        } = binding
        else {
            return Err(AuditError::Unbound);
        };
        let selected = Self {
            repository: recorded(repository)?,
            worktree: recorded(worktree)?,
            git: recorded(git.git_dir())?,
            common: recorded(git.common_dir())?,
        };
        let common = Path::new(selected.common.recorded_path());
        let private = Path::new(selected.git.recorded_path());
        if common != Path::new(repository).join(".git")
            || (private != common && private.parent() != Some(common.join("worktrees").as_path()))
        {
            return Err(AuditError::Binding);
        }
        selected.recheck()?;
        Ok(selected)
    }

    /// Builds only the bound, non-paged configuration query, without executing a process.
    /// A future launcher must also control alternate Git-location environment variables.
    ///
    /// # Errors
    /// Refuses when the held roots or their current common-directory binding cannot be rechecked.
    pub(crate) fn audit_arguments(&self) -> Result<Vec<OsString>, AuditError> {
        let mut arguments = self.bound_arguments()?;
        arguments.extend(
            [
                "config",
                "--null",
                "--list",
                "--show-origin",
                "--show-scope",
                "--includes",
            ]
            .map(OsString::from),
        );
        Ok(arguments)
    }

    /// Rechecks the held binding before constructing an explicitly located invocation.
    fn bound_arguments(&self) -> Result<Vec<OsString>, AuditError> {
        self.recheck()?;
        Ok([
            "--no-pager".into(),
            "-C".into(),
            self.worktree.recorded_path().into(),
            format!("--git-dir={}", self.git.recorded_path()).into(),
            format!("--work-tree={}", self.worktree.recorded_path()).into(),
        ]
        .into())
    }

    /// Checks complete stdout from a successful bound query; it is not a launch authorization.
    /// Callers must reject failed, sampled or incomplete producer results and screen diagnostics.
    ///
    /// # Errors
    /// Refuses unsupported scopes, malformed or over-bound output, forbidden settings and changed roots.
    pub(crate) fn audit_output(&self, bytes: &[u8]) -> Result<(), AuditError> {
        self.recheck()?;
        config::audit(self, bytes)?;
        self.recheck()
    }

    /// Revalidates the private directory's current common target without reading the worktree pointer.
    fn recheck(&self) -> Result<(), AuditError> {
        self.roots()?;
        match LocatorFile::open(&self.git, LocatorKind::CommonDirectory) {
            Ok(mut locator) => {
                let target = Path::new(self.git.recorded_path()).join(locator.target()?);
                let common = DirectoryIdentity::open(&target)?;
                if common.recorded_path() != self.common.recorded_path() {
                    return Err(AuditError::Binding);
                }
                locator.recheck()?;
                common.recheck()?;
            }
            Err(MetadataError::Io(error))
                if error.kind() == io::ErrorKind::NotFound
                    && self.git.recorded_path() == self.common.recorded_path() => {}
            Err(error) => return Err(error.into()),
        }
        self.roots()
    }

    /// Checks every independently held root under its original selection.
    fn roots(&self) -> Result<(), AuditError> {
        for root in [&self.repository, &self.worktree, &self.git, &self.common] {
            root.recheck()?;
        }
        Ok(())
    }

    /// Classifies native path components against all bound root coordinates.
    fn contains(&self, path: &Path) -> bool {
        [&self.repository, &self.worktree, &self.git, &self.common]
            .into_iter()
            .any(|root| path.starts_with(root.recorded_path()))
    }
}

/// Requires the recorded spelling itself to be canonical rather than adopting an alias.
fn recorded(path: &str) -> Result<Arc<DirectoryIdentity>, AuditError> {
    let selected = DirectoryIdentity::open(Path::new(path))?;
    if selected.recorded_path() != path {
        return Err(AuditError::Binding);
    }
    Ok(selected)
}

#[cfg(test)]
mod tests;

#[cfg(all(test, target_os = "linux"))]
pub(crate) use remote::query_fixture;
