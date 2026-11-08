//! One reciprocal linked layout retains all original directory selections, locator bytes and target edges.

use cap_fs_ext::MetadataExt as _;

use super::{DirectoryIdentity, LinkedError, LinkedGitLayout, LocatorKind, MetadataKind};
use crate::filesystem::identity::layout::CommonGitLayout;
use crate::filesystem::identity::metadata::target::BacklinkTarget;
use crate::filesystem::identity::metadata::{LocatorFile, MetadataFile};
use crate::filesystem::identity::native::{NativeDirectory, control::VerificationControl, graph};

/// Disjoint original observations for one synchronous linked-layout verification.
///
/// This borrow carries no completed check; only the current graph supplies directory verification.
pub(in crate::filesystem::identity) struct LinkedVerification<'observations> {
    worktree: &'observations DirectoryIdentity,
    private: &'observations DirectoryIdentity,
    private_slot: &'observations DirectoryIdentity,
    resolved_common: &'observations DirectoryIdentity,
    common: &'observations CommonGitLayout,
    head: &'observations MetadataFile,
    pointer: &'observations mut LocatorFile,
    commondir: &'observations mut LocatorFile,
    backlink: &'observations mut LocatorFile,
    target: &'observations BacklinkTarget,
}

impl LinkedGitLayout {
    /// Borrows every original linked observation while keeping locator readers exclusive.
    pub(in crate::filesystem::identity) fn verification(&mut self) -> LinkedVerification<'_> {
        LinkedVerification {
            worktree: &self.worktree,
            private: &self.private,
            private_slot: &self.private_slot,
            resolved_common: &self.resolved_common,
            common: &self.common,
            head: &self.head,
            pointer: &mut self.pointer,
            commondir: &mut self.commondir,
            backlink: &mut self.backlink,
            target: &self.target,
        }
    }

    /// Checks the complete original linked layout without refreshing any locator or namespace.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), LinkedError> {
        control.checkpoint()?;
        let mut selected = self.verification();
        selected.require_roles()?;
        graph::verify_roots_controlled(selected.original_directories(), control, |checked| {
            selected.recheck_within(&checked)
        })
    }
}

impl<'observations> LinkedVerification<'observations> {
    /// Borrows every original directory field without completing a verification.
    pub(in crate::filesystem::identity) fn original_directories(
        &self,
    ) -> [&'observations NativeDirectory; 7] {
        let [repository, git, objects] = self.common.original_directories();
        [
            self.worktree.native.as_ref(),
            self.private.native.as_ref(),
            self.private_slot.native.as_ref(),
            self.resolved_common.native.as_ref(),
            repository,
            git,
            objects,
        ]
    }

    /// Borrows the original repository and common directory used for scope agreement.
    pub(in crate::filesystem::identity) fn shared_roots(
        &self,
    ) -> [&'observations DirectoryIdentity; 2] {
        let common: &'observations CommonGitLayout = self.common;
        [common.repository().as_ref(), common.git().as_ref()]
    }

    /// Requires the exact original namespace and role of each retained marker.
    pub(in crate::filesystem::identity) fn require_roles(&self) -> Result<(), LinkedError> {
        self.pointer
            .require_locator(self.worktree, LocatorKind::Worktree)?;
        self.commondir
            .require_locator(self.private, LocatorKind::CommonDirectory)?;
        self.backlink
            .require_locator(self.private, LocatorKind::Backlink)?;
        self.head.require_marker(self.private, MetadataKind::Head)?;
        self.common.require_markers()?;
        Ok(())
    }

    /// Checks every local original relationship within the complete original directory frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &mut self,
        checked: &graph::CheckedDirectories<'_, '_>,
    ) -> Result<(), LinkedError> {
        for root in self.original_directories() {
            checked.require(root)?;
        }
        self.pointer.recheck_within(checked)?;
        self.commondir.recheck_within(checked)?;
        self.backlink.recheck_within(checked)?;
        self.common.recheck_within(checked)?;
        self.head.recheck_within(checked)?;
        let control = checked.controls();
        require_same_controlled(self.private, self.private_slot, control)?;
        require_same_controlled(self.resolved_common, self.common.git(), control)?;
        self.target.recheck_within(self.pointer, checked)?;
        Ok(())
    }
}

fn require_same_controlled(
    first: &DirectoryIdentity,
    second: &DirectoryIdentity,
    control: VerificationControl<'_>,
) -> Result<(), LinkedError> {
    if first.recorded_path() != second.recorded_path() {
        return Err(LinkedError::Unsupported);
    }
    let first = control.query(|| first.directory().0.dir_metadata())?;
    let second = control.query(|| second.directory().0.dir_metadata())?;
    if first.dev() != second.dev() || first.ino() != second.ino() {
        return Err(LinkedError::Unsupported);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
