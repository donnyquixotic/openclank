//! Discovery checks every original ancestor marker and represented root inside one complete original graph.

use super::{DirectoryIdentity, DiscoveryError, Path, RepositoryDiscovery, SelectedRoots};
use crate::filesystem::identity::marker::{GitMarker, MarkerVerification};
use crate::filesystem::identity::native::{NativeDirectory, control::VerificationControl, graph};
use crate::filesystem::identity::{IdentityError, VerificationError};
use cap_fs_ext::MetadataExt as _;

/// Disjoint original discovery inputs, with exclusive marker readers and no completed checks.
pub(in crate::filesystem::identity) struct DiscoveryVerification<'observations> {
    invocation: &'observations DirectoryIdentity,
    roots: &'observations SelectedRoots,
    markers: Vec<MarkerVerification<'observations>>,
}

impl RepositoryDiscovery {
    /// Borrows original roots and exclusive marker readers without completing any checks.
    pub(in crate::filesystem::identity) fn verification(
        &mut self,
    ) -> Result<DiscoveryVerification<'_>, DiscoveryError> {
        let mut markers = Vec::new();
        for marker in &mut self.markers {
            markers
                .try_reserve(1)
                .map_err(|_| IdentityError::from(VerificationError::Storage))?;
            let marker = GitMarker::verification(marker);
            marker.require_roles()?;
            markers.push(marker);
        }
        Ok(DiscoveryVerification {
            invocation: &self.invocation,
            roots: &self.roots,
            markers,
        })
    }

    /// Checks complete original discovery without adopting or skipping any marker or scope.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), DiscoveryError> {
        control.checkpoint()?;
        let mut selected = self.verification()?;
        let mut roots = Vec::new();
        for marker in &selected.markers {
            for root in marker.original_directories().into_iter().flatten() {
                roots
                    .try_reserve(1)
                    .map_err(|_| IdentityError::from(VerificationError::Storage))?;
                roots.push(root);
            }
        }
        graph::verify_roots_controlled(
            selected.represented_directories().into_iter().chain(roots),
            control,
            |checked| selected.recheck_within(&checked),
        )
    }
}

impl<'observations> DiscoveryVerification<'observations> {
    fn represented_directories(&self) -> [&'observations NativeDirectory; 5] {
        [
            self.invocation.native.as_ref(),
            self.roots.repository.native.as_ref(),
            self.roots.worktree.native.as_ref(),
            self.roots.git.native.as_ref(),
            self.roots.common.native.as_ref(),
        ]
    }

    /// Borrows every original represented and marker root without checked state.
    pub(in crate::filesystem::identity) fn original_directories(
        &self,
    ) -> impl Iterator<Item = &'observations NativeDirectory> + '_ {
        self.represented_directories().into_iter().chain(
            self.markers
                .iter()
                .flat_map(|marker| marker.original_directories().into_iter().flatten()),
        )
    }

    /// Borrows original repository and worktree inputs for lock agreement.
    pub(in crate::filesystem::identity) fn root_pair(
        &self,
    ) -> [&'observations DirectoryIdentity; 2] {
        [&self.roots.repository, &self.roots.worktree]
    }

    /// Checks the original discovery leaves within its current complete owner frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &mut self,
        checked: &graph::CheckedDirectories<'_, '_>,
    ) -> Result<(), DiscoveryError> {
        for root in self.represented_directories() {
            checked.require(root)?;
        }
        for marker in &mut self.markers {
            marker.recheck_within(checked)?;
            if let Some([repository, common]) = marker.shared_roots() {
                self.roots
                    .require_shared_controlled(repository, common, checked.controls())?;
            }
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

impl SelectedRoots {
    fn require_shared_controlled(
        &self,
        repository: &DirectoryIdentity,
        common: &DirectoryIdentity,
        control: VerificationControl<'_>,
    ) -> Result<(), DiscoveryError> {
        if self.repository.recorded_path() != repository.recorded_path()
            || self.common.recorded_path() != common.recorded_path()
            || !same_controlled(&self.repository, repository, control)?
            || !same_controlled(&self.common, common, control)?
        {
            return Err(DiscoveryError::ScopeConflict);
        }
        Ok(())
    }
}

fn same_controlled(
    first: &DirectoryIdentity,
    second: &DirectoryIdentity,
    control: VerificationControl<'_>,
) -> Result<bool, DiscoveryError> {
    let first = control.query(|| first.directory().0.dir_metadata())?;
    let second = control.query(|| second.directory().0.dir_metadata())?;
    Ok(first.dev() == second.dev() && first.ino() == second.ino())
}

#[cfg(test)]
mod tests;
