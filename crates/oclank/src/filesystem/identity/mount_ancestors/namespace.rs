//! Finite physical ancestry retains complete mount proofs through the invocation namespace root.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::{MountAncestorError, MountAncestors, checkpoint};
use crate::filesystem::identity::DirectoryIdentity;
#[cfg(test)]
use crate::filesystem::identity::name_profile::directory_mount;
use crate::filesystem::identity::name_profile::{MountIdentity, directory_mount_controlled};
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};

/// Original physical ancestors and participating mount tuples, without an exclusion verdict.
pub(crate) struct NamespaceAncestors {
    root: Arc<DirectoryIdentity>,
    segments: Vec<MountAncestors>,
}

impl NamespaceAncestors {
    /// Extends the original worktree's supported mount proof through every upper mount to `/`.
    pub(crate) fn observe(
        root: Arc<DirectoryIdentity>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Self, MountAncestorError> {
        Self::observe_controlled(
            root,
            deadline,
            cancel,
            VerificationControl::bounded(deadline, cancel),
        )
    }

    fn observe_controlled(
        root: Arc<DirectoryIdentity>,
        deadline: Instant,
        cancel: &CancellationToken,
        control: VerificationControl<'_>,
    ) -> Result<Self, MountAncestorError> {
        let mut current = Arc::clone(&root);
        let mut segments = Vec::new();
        loop {
            checkpoint(deadline, cancel)?;
            let segment = MountAncestors::observe_controlled(current, deadline, cancel, control)?;
            let parent = segment.point.parent_controlled(control)?;
            if let Some(parent) = &parent {
                require_upper_mount_controlled(&segment, parent, control)?;
            } else if segment.point.canonical_path() != Path::new("/") {
                return Err(MountAncestorError::Changed);
            }
            segments.try_reserve(1)?;
            segments.push(segment);
            match parent {
                Some(parent) => current = DirectoryIdentity::bind(parent)?,
                None => break,
            }
        }
        let result = Self { root, segments };
        result.recheck_controlled(deadline, cancel, control)?;
        Ok(result)
    }

    /// Visits original directories from the worktree through `/`, without enumerating children.
    pub(crate) fn directories(&self) -> impl Iterator<Item = &Arc<NativeDirectory>> {
        self.segments.iter().flat_map(|segment| &segment.ancestors)
    }

    /// Brackets every fresh participating kernel tuple with complete original-chain checks.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), MountAncestorError> {
        self.recheck_controlled(
            deadline,
            cancel,
            VerificationControl::bounded(deadline, cancel),
        )
    }

    fn recheck_controlled(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
        control: VerificationControl<'_>,
    ) -> Result<(), MountAncestorError> {
        graph::verify_roots_controlled(self.native_roots(), control, |checked| {
            self.recheck_within(&checked, deadline, cancel)
        })
    }

    /// Borrows every original native dependency for an enclosing metadata owner.
    pub(in crate::filesystem::identity) fn native_roots(
        &self,
    ) -> impl Iterator<Item = &NativeDirectory> {
        checks::roots(self)
    }

    /// Brackets the complete current kernel pass with original namespace facts in the same frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), MountAncestorError> {
        checks::facts(self, checked)?;
        self.read_tables(deadline, cancel)?;
        checks::facts(self, checked)
    }

    fn read_tables(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), MountAncestorError> {
        for segment in &self.segments {
            checkpoint(deadline, cancel)?;
            if segment
                .kernel
                .read_table(segment.mount.mount, deadline, cancel)?
                != segment.mount
            {
                return Err(MountAncestorError::Changed);
            }
        }
        Ok(())
    }

    fn recheck_chain_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), MountAncestorError> {
        checks::recheck_chain(self, control)
    }
}

#[cfg(test)]
fn require_upper_mount(
    child: &MountAncestors,
    parent: &NativeDirectory,
) -> Result<MountIdentity, MountAncestorError> {
    require_upper_mount_controlled(child, parent, VerificationControl::unbounded())
}

fn require_upper_mount_controlled(
    child: &MountAncestors,
    parent: &NativeDirectory,
    control: VerificationControl<'_>,
) -> Result<MountIdentity, MountAncestorError> {
    let mount = directory_mount_controlled(parent, control)?;
    if mount.id != child.mount.parent_id || mount == child.mount.mount {
        return Err(MountAncestorError::Changed);
    }
    Ok(mount)
}

mod checks;

#[cfg(test)]
mod tests;
