//! Physical ancestor markers must agree before an existing repository can be selected.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::marker::{GitMarker, MarkerError};
use super::metadata::LocatorFile;
use super::{DirectoryIdentity, IdentityError, same_directory};

/// Why an invocation cannot select a supported existing repository scope.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DiscoveryError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Marker(#[from] MarkerError),
    #[error("no supported repository marker was found")]
    NoRepository,
    #[error("ancestor repository scopes disagree")]
    ScopeConflict,
    #[error("invocation is inside Git metadata")]
    InsideGit,
}

struct RootView<'a> {
    repository: &'a Arc<DirectoryIdentity>,
    worktree: &'a Arc<DirectoryIdentity>,
    git: &'a Arc<DirectoryIdentity>,
    common: &'a Arc<DirectoryIdentity>,
}

struct SelectedRoots {
    repository: Arc<DirectoryIdentity>,
    worktree: Arc<DirectoryIdentity>,
    git: Arc<DirectoryIdentity>,
    common: Arc<DirectoryIdentity>,
}

impl SelectedRoots {
    fn new(roots: &RootView<'_>) -> Self {
        Self {
            repository: Arc::clone(roots.repository),
            worktree: Arc::clone(roots.worktree),
            git: Arc::clone(roots.git),
            common: Arc::clone(roots.common),
        }
    }

    fn require_shared(&self, roots: &RootView<'_>) -> Result<(), DiscoveryError> {
        if self.repository.recorded_path() != roots.repository.recorded_path()
            || self.common.recorded_path() != roots.common.recorded_path()
            || !same_directory(self.repository.directory(), roots.repository.directory())?
            || !same_directory(self.common.directory(), roots.common.directory())?
        {
            return Err(DiscoveryError::ScopeConflict);
        }
        Ok(())
    }
}

/// A selected layout plus every ancestor's original marker or absence observation.
pub(crate) struct RepositoryDiscovery {
    invocation: Arc<DirectoryIdentity>,
    roots: SelectedRoots,
    markers: Vec<GitMarker>,
}

impl RepositoryDiscovery {
    /// Walks canonical invocation ancestors through the root without running Git.
    pub(crate) fn open(path: &Path) -> Result<Self, DiscoveryError> {
        let invocation = DirectoryIdentity::open(path)?;
        let canonical = PathBuf::from(invocation.recorded_path());
        let parents = canonical.ancestors().skip(1).map(DirectoryIdentity::open);
        Self::collect(invocation, parents)
    }

    /// Limits test discovery to owned fixtures instead of ambient Git metadata.
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(crate) fn within_fixture(path: &Path, boundary: &Path) -> Result<Self, DiscoveryError> {
        let boundary = std::fs::canonicalize(boundary).map_err(IdentityError::from)?;
        let invocation = DirectoryIdentity::open(path)?;
        let canonical = PathBuf::from(invocation.recorded_path());
        let parents = canonical
            .ancestors()
            .skip(1)
            .take_while(|path| path.starts_with(&boundary))
            .map(DirectoryIdentity::open);
        Self::collect(invocation, parents)
    }

    fn collect(
        invocation: Arc<DirectoryIdentity>,
        parents: impl Iterator<Item = Result<Arc<DirectoryIdentity>, IdentityError>>,
    ) -> Result<Self, DiscoveryError> {
        let mut selected: Option<SelectedRoots> = None;
        let mut markers = Vec::new();
        for directory in std::iter::once(Ok(Arc::clone(&invocation))).chain(parents) {
            let marker = GitMarker::open(&directory?)?;
            if let Some(roots) = marker_roots(&marker) {
                match &selected {
                    Some(selected) => selected.require_shared(&roots)?,
                    None => selected = Some(SelectedRoots::new(&roots)),
                }
            }
            markers.push(marker);
        }
        let roots = selected.ok_or(DiscoveryError::NoRepository)?;
        let mut selected = Self {
            invocation,
            roots,
            markers,
        };
        selected.recheck()?;
        Ok(selected)
    }

    /// Borrows original linked locators from every retained invocation ancestor.
    pub(crate) fn locators(&self) -> impl Iterator<Item = &LocatorFile> {
        self.markers
            .iter()
            .filter_map(|marker| match marker {
                GitMarker::Linked(selected) => Some(selected.locators()),
                GitMarker::Absent(_) | GitMarker::Ordinary(_) => None,
            })
            .flatten()
    }

    /// Borrows the original canonical invocation selection.
    pub(crate) const fn invocation(&self) -> &Arc<DirectoryIdentity> {
        &self.invocation
    }

    /// Borrows the main repository selected by the nearest supported marker.
    pub(crate) const fn repository(&self) -> &Arc<DirectoryIdentity> {
        &self.roots.repository
    }

    /// Borrows the selected worktree root, including for deep invocations.
    pub(crate) const fn worktree(&self) -> &Arc<DirectoryIdentity> {
        &self.roots.worktree
    }

    /// Borrows the selected private Git directory.
    pub(crate) const fn git(&self) -> &Arc<DirectoryIdentity> {
        &self.roots.git
    }

    /// Borrows the selected ordinary common Git directory.
    pub(crate) const fn common(&self) -> &Arc<DirectoryIdentity> {
        &self.roots.common
    }

    /// Visits canonical ancestors from invocation through root, including absent markers.
    pub(crate) fn ancestor_paths(&self) -> impl Iterator<Item = &str> {
        self.ancestor_directories()
            .map(|directory| directory.recorded_path())
    }

    /// Borrows the original invocation and physical ancestor directory selections.
    pub(crate) fn ancestor_directories(&self) -> impl Iterator<Item = &Arc<DirectoryIdentity>> {
        self.markers.iter().map(marker_directory)
    }

    /// Rechecks every marker and absence before the selected roots can be used.
    pub(crate) fn recheck(&mut self) -> Result<(), DiscoveryError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(super::native::control::VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        self.recheck_cold()
    }

    #[cfg(not(target_os = "linux"))]
    fn recheck_cold(&mut self) -> Result<(), DiscoveryError> {
        for marker in &mut self.markers {
            marker.recheck()?;
        }
        let invocation = Path::new(self.invocation.recorded_path());
        if invocation.starts_with(self.roots.git.recorded_path())
            || invocation.starts_with(self.roots.common.recorded_path())
        {
            return Err(DiscoveryError::InsideGit);
        }
        Ok(())
    }
}

fn marker_directory(marker: &GitMarker) -> &Arc<DirectoryIdentity> {
    match marker {
        GitMarker::Absent(directory) => directory,
        GitMarker::Ordinary(selected) => selected.repository(),
        GitMarker::Linked(selected) => selected.worktree(),
    }
}

fn marker_roots(marker: &GitMarker) -> Option<RootView<'_>> {
    match marker {
        GitMarker::Absent(_) => None,
        GitMarker::Ordinary(selected) => Some(RootView {
            repository: selected.repository(),
            worktree: selected.repository(),
            git: selected.git(),
            common: selected.git(),
        }),
        GitMarker::Linked(selected) => Some(RootView {
            repository: selected.repository(),
            worktree: selected.worktree(),
            git: selected.git(),
            common: selected.common(),
        }),
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

#[cfg(target_os = "linux")]
mod frame;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) use frame::DiscoveryVerification;
