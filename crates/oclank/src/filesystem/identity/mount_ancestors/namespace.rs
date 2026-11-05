//! Finite physical ancestry retains complete mount proofs through the invocation namespace root.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::{MountAncestorError, MountAncestors, checkpoint, require_same};
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::name_profile::{MountIdentity, directory_mount};
use crate::filesystem::identity::native::NativeDirectory;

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
        let mut current = Arc::clone(&root);
        let mut segments = Vec::new();
        loop {
            checkpoint(deadline, cancel)?;
            let segment = MountAncestors::observe(current, deadline, cancel)?;
            let parent = segment.point.parent()?;
            if let Some(parent) = &parent {
                require_upper_mount(&segment, parent)?;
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
        result.recheck(deadline, cancel)?;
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
        self.recheck_chain(deadline, cancel)?;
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
        self.recheck_chain(deadline, cancel)
    }

    fn recheck_chain(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), MountAncestorError> {
        checkpoint(deadline, cancel)?;
        self.root.recheck()?;
        let first = self.segments.first().ok_or(MountAncestorError::Changed)?;
        if !Arc::ptr_eq(&first.root, &self.root) {
            return Err(MountAncestorError::Changed);
        }
        for segment in &self.segments {
            segment.recheck_chain(deadline, cancel)?;
        }
        for (child, upper) in self.segments.iter().zip(self.segments.iter().skip(1)) {
            checkpoint(deadline, cancel)?;
            let parent = child.point.parent()?.ok_or(MountAncestorError::Changed)?;
            if require_upper_mount(child, &parent)? != upper.mount.mount {
                return Err(MountAncestorError::Changed);
            }
            require_same(&parent, &upper.root.native)?;
        }
        let last = self.segments.last().ok_or(MountAncestorError::Changed)?;
        if last.point.canonical_path() != Path::new("/") || last.point.parent()?.is_some() {
            return Err(MountAncestorError::Changed);
        }
        checkpoint(deadline, cancel)
    }
}

fn require_upper_mount(
    child: &MountAncestors,
    parent: &NativeDirectory,
) -> Result<MountIdentity, MountAncestorError> {
    let mount = directory_mount(parent)?;
    if mount.id != child.mount.parent_id || mount == child.mount.mount {
        return Err(MountAncestorError::Changed);
    }
    Ok(mount)
}

#[cfg(test)]
mod tests;
