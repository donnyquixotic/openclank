//! Discovery checks every original ancestor marker and represented root inside one complete original graph.

use super::{DirectoryIdentity, DiscoveryError, Path, RepositoryDiscovery, SelectedRoots};
use crate::filesystem::identity::marker::{GitMarker, MarkerVerification};
use crate::filesystem::identity::native::{control::VerificationControl, graph};
use crate::filesystem::identity::{IdentityError, VerificationError};
use cap_fs_ext::MetadataExt as _;

impl RepositoryDiscovery {
    /// Checks complete original discovery without adopting or skipping any marker or scope.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), DiscoveryError> {
        control.checkpoint()?;
        let mut markers: Vec<MarkerVerification<'_>> = Vec::new();
        for marker in &mut self.markers {
            markers
                .try_reserve(1)
                .map_err(|_| IdentityError::from(VerificationError::Storage))?;
            let marker = GitMarker::verification(marker);
            marker.require_roles()?;
            markers.push(marker);
        }
        let mut roots = Vec::new();
        for marker in &markers {
            for root in marker.original_directories().into_iter().flatten() {
                roots
                    .try_reserve(1)
                    .map_err(|_| IdentityError::from(VerificationError::Storage))?;
                roots.push(root);
            }
        }
        let represented = [
            &self.invocation.native,
            &self.roots.repository.native,
            &self.roots.worktree.native,
            &self.roots.git.native,
            &self.roots.common.native,
        ];
        graph::verify_roots_controlled(
            represented.into_iter().map(AsRef::as_ref).chain(roots),
            control,
            |checked| {
                for root in represented {
                    checked.require(root)?;
                }
                for marker in &mut markers {
                    marker.recheck_within(&checked)?;
                    if let Some([repository, common]) = marker.shared_roots() {
                        self.roots
                            .require_shared_controlled(repository, common, control)?;
                    }
                }
                let invocation = Path::new(self.invocation.recorded_path());
                if invocation.starts_with(self.roots.git.recorded_path())
                    || invocation.starts_with(self.roots.common.recorded_path())
                {
                    return Err(DiscoveryError::InsideGit);
                }
                Ok(())
            },
        )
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
