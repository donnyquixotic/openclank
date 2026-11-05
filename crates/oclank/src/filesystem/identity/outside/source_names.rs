//! Policy source names derive from the lock's original native data and repository roots.

use std::path::{Path, PathBuf};

use oclank_core::record::ContentHash;

use super::binding_lock::{BindingLock, BindingLockError};
use super::private::PrivateError;
use super::require_outside;

/// Selected native names only; source observations, protection and activation remain required.
#[derive(Eq, PartialEq)]
pub(crate) struct SourceNames {
    rules: PathBuf,
    global: PathBuf,
    repository: PathBuf,
    baseline: PathBuf,
    lock: PathBuf,
    project: PathBuf,
}

impl SourceNames {
    /// Derives exact names without opening source namespaces or reading their bodies.
    pub(crate) fn select(lock: &BindingLock) -> Result<Self, BindingLockError> {
        lock.recheck()?;
        let data = lock.data();
        let rules = data.canonical_path().join("rules");
        let key = ContentHash::of(data.repository.recorded_path().as_bytes());
        let selected = Self {
            global: rules.join("global.toml"),
            repository: rules.join(format!("{}.toml", key.as_str())),
            baseline: rules.join(format!("{}.project.toml", key.as_str())),
            lock: rules.join(format!("{}.lock", key.as_str())),
            project: Path::new(data.worktree.recorded_path()).join(".oclank/config.toml"),
            rules,
        };
        for path in [
            &selected.rules,
            &selected.global,
            &selected.repository,
            &selected.baseline,
            &selected.lock,
        ] {
            require_outside(path, &data.repository, &data.worktree).map_err(PrivateError::from)?;
        }
        lock.recheck()?;
        Ok(selected)
    }

    /// Borrows the outside namespace proposed for trusted sources and their lock.
    pub(crate) fn rules(&self) -> &Path {
        &self.rules
    }

    /// Borrows the shared user-global source name.
    pub(crate) fn global(&self) -> &Path {
        &self.global
    }

    /// Borrows the user repository source name with the full main-root key.
    pub(crate) fn repository(&self) -> &Path {
        &self.repository
    }

    /// Borrows the project-restriction baseline name shared by this main repository's worktrees.
    pub(crate) fn baseline(&self) -> &Path {
        &self.baseline
    }

    /// Borrows the repository rules-lock name; the binding lock must be acquired first.
    pub(crate) fn lock(&self) -> &Path {
        &self.lock
    }

    /// Borrows the project source at the selected worktree root.
    pub(crate) fn project(&self) -> &Path {
        &self.project
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
