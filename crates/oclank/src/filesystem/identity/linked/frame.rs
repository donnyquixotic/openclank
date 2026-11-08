//! One reciprocal linked layout retains all original directory selections, locator bytes and target edges.

use cap_fs_ext::MetadataExt as _;

use super::{DirectoryIdentity, LinkedError, LinkedGitLayout, LocatorKind, MetadataKind};
use crate::filesystem::identity::native::{control::VerificationControl, graph};

impl LinkedGitLayout {
    /// Checks the complete original linked layout without refreshing any locator or namespace.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &mut self,
        control: VerificationControl<'_>,
    ) -> Result<(), LinkedError> {
        control.checkpoint()?;
        self.pointer
            .require_locator(&self.worktree, LocatorKind::Worktree)?;
        self.commondir
            .require_locator(&self.private, LocatorKind::CommonDirectory)?;
        self.backlink
            .require_locator(&self.private, LocatorKind::Backlink)?;
        self.head
            .require_marker(&self.private, MetadataKind::Head)?;
        self.common.require_markers()?;
        let roots = [
            &self.worktree.native,
            &self.private.native,
            &self.private_slot.native,
            &self.resolved_common.native,
        ];
        graph::verify_roots_controlled(
            roots
                .into_iter()
                .map(AsRef::as_ref)
                .chain(self.common.original_directories()),
            control,
            |checked| {
                for root in roots {
                    checked.require(root)?;
                }
                self.pointer.recheck_within(&checked)?;
                self.commondir.recheck_within(&checked)?;
                self.backlink.recheck_within(&checked)?;
                self.common.recheck_within(&checked)?;
                self.head.recheck_within(&checked)?;
                require_same_controlled(&self.private, &self.private_slot, control)?;
                require_same_controlled(&self.resolved_common, self.common.git(), control)?;
                self.target.recheck_within(&self.pointer, &checked)?;
                Ok(())
            },
        )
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
