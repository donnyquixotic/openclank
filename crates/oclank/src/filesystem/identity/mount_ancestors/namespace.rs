//! Finite physical ancestry retains complete mount proofs through the invocation namespace root.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::{MountAncestorError, MountAncestors, checkpoint, require_same_controlled};
use crate::filesystem::identity::DirectoryIdentity;
#[cfg(test)]
use crate::filesystem::identity::name_profile::directory_mount;
use crate::filesystem::identity::name_profile::{MountIdentity, directory_mount_controlled};
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::control::VerificationControl;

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
        self.recheck_chain_controlled(control)?;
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
        self.recheck_chain_controlled(control)
    }

    fn recheck_chain_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), MountAncestorError> {
        control.checkpoint()?;
        self.root.native.recheck_controlled(control)?;
        let first = self.segments.first().ok_or(MountAncestorError::Changed)?;
        if !Arc::ptr_eq(&first.root, &self.root) {
            return Err(MountAncestorError::Changed);
        }
        for segment in &self.segments {
            segment.recheck_chain_controlled(control)?;
        }
        for (child, upper) in self.segments.iter().zip(self.segments.iter().skip(1)) {
            control.checkpoint()?;
            let parent = child
                .point
                .parent_controlled(control)?
                .ok_or(MountAncestorError::Changed)?;
            if require_upper_mount_controlled(child, &parent, control)? != upper.mount.mount {
                return Err(MountAncestorError::Changed);
            }
            require_same_controlled(&parent, &upper.root.native, control)?;
        }
        let last = self.segments.last().ok_or(MountAncestorError::Changed)?;
        if last.point.canonical_path() != Path::new("/")
            || last.point.parent_controlled(control)?.is_some()
        {
            return Err(MountAncestorError::Changed);
        }
        control.checkpoint().map_err(MountAncestorError::from)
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

#[cfg(test)]
mod tests;
