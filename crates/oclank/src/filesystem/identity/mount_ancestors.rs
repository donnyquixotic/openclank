//! Original worktree and mount-root observations retain physical parents without granting access.

use std::collections::TryReserveError;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::mount_table::MountEntry;
use super::name_profile::{MountIdentity, NameProfileError, directory_mount};
use super::native::NativeDirectory;
use super::native::control::VerificationControl;
use super::procfs::{Procfs, ProcfsError};
use super::{DirectoryIdentity, IdentityError, VerificationError, same_directory};

pub(crate) mod namespace;

/// Why original worktree-to-mount-root facts cannot be established or reused.
#[derive(Debug, thiserror::Error)]
pub(crate) enum MountAncestorError {
    #[error("original worktree mount or physical ancestor changed")]
    Changed,
    #[error("mount ancestor observation was cancelled")]
    Cancelled,
    #[error("mount ancestor observation exceeded its deadline")]
    TimedOut,
    #[error("mount ancestor storage is unavailable")]
    Storage(#[from] TryReserveError),
    #[error(transparent)]
    Identity(IdentityError),
    #[error(transparent)]
    Name(NameProfileError),
    #[error(transparent)]
    Kernel(#[from] ProcfsError),
}

impl From<IdentityError> for MountAncestorError {
    fn from(error: IdentityError) -> Self {
        match error {
            IdentityError::Verification(VerificationError::Cancelled) => Self::Cancelled,
            IdentityError::Verification(VerificationError::TimedOut) => Self::TimedOut,
            other => Self::Identity(other),
        }
    }
}

impl From<NameProfileError> for MountAncestorError {
    fn from(error: NameProfileError) -> Self {
        match error {
            NameProfileError::Identity(IdentityError::Verification(
                VerificationError::Cancelled,
            )) => Self::Cancelled,
            NameProfileError::Identity(IdentityError::Verification(
                VerificationError::TimedOut,
            )) => Self::TimedOut,
            other => Self::Name(other),
        }
    }
}

/// Retained metadata observations; contextual exclusions and tool admission remain separate.
pub(crate) struct MountAncestors {
    root: Arc<DirectoryIdentity>,
    kernel: Procfs,
    mount: MountEntry,
    point: Arc<NativeDirectory>,
    ancestors: Vec<Arc<NativeDirectory>>,
}

impl MountAncestors {
    /// Binds a complete fresh kernel tuple to the original worktree's actual physical parents.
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
        checkpoint(deadline, cancel)?;
        root.recheck()?;
        let wanted = directory_mount(&root.native)?;
        let kernel = Procfs::open_controlled(control)?;
        let mount = kernel.read_table(wanted, deadline, cancel)?;
        let point = NativeDirectory::open_controlled(
            Path::new(OsStr::from_bytes(&mount.mount_point)),
            control,
        )?;
        require_mount(&point, wanted)?;
        if point.canonical_path().as_os_str().as_bytes() != mount.mount_point {
            return Err(MountAncestorError::Changed);
        }
        let ancestors = collect_ancestors(Arc::clone(&root.native), &point, wanted, || {
            checkpoint(deadline, cancel)
        })?;
        let result = Self {
            root,
            kernel,
            mount,
            point,
            ancestors,
        };
        result.recheck(deadline, cancel)?;
        Ok(result)
    }

    /// Repeats original-name, physical-parent and complete current-kernel checks.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), MountAncestorError> {
        self.recheck_chain(deadline, cancel)?;
        if self.kernel.read_table(self.mount.mount, deadline, cancel)? != self.mount {
            return Err(MountAncestorError::Changed);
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
        self.point.recheck()?;
        if self.point.canonical_path().as_os_str().as_bytes() != self.mount.mount_point {
            return Err(MountAncestorError::Changed);
        }
        require_mount(&self.point, self.mount.mount)?;
        let first = self.ancestors.first().ok_or(MountAncestorError::Changed)?;
        let last = self.ancestors.last().ok_or(MountAncestorError::Changed)?;
        require_same(first, &self.root.native)?;
        require_same(last, &self.point)?;
        for held in &self.ancestors {
            checkpoint(deadline, cancel)?;
            require_mount(held, self.mount.mount)?;
        }
        for (child, parent) in self.ancestors.iter().zip(self.ancestors.iter().skip(1)) {
            checkpoint(deadline, cancel)?;
            let actual = child.parent()?.ok_or(MountAncestorError::Changed)?;
            require_mount(&actual, self.mount.mount)?;
            require_same(&actual, parent)?;
        }
        checkpoint(deadline, cancel)
    }
}

fn collect_ancestors(
    mut current: Arc<NativeDirectory>,
    point: &NativeDirectory,
    wanted: MountIdentity,
    mut check: impl FnMut() -> Result<(), MountAncestorError>,
) -> Result<Vec<Arc<NativeDirectory>>, MountAncestorError> {
    let mut ancestors = Vec::new();
    loop {
        check()?;
        require_mount(&current, wanted)?;
        let reached = same_directory(current.directory(), point.directory())?;
        let parent = if reached {
            None
        } else {
            Some(current.parent()?.ok_or(MountAncestorError::Changed)?)
        };
        ancestors.try_reserve(1)?;
        ancestors.push(current);
        match parent {
            Some(next) => current = next,
            None => return Ok(ancestors),
        }
    }
}

fn require_mount(
    directory: &NativeDirectory,
    expected: MountIdentity,
) -> Result<(), MountAncestorError> {
    if directory_mount(directory)? != expected {
        return Err(MountAncestorError::Changed);
    }
    Ok(())
}

fn require_same(first: &NativeDirectory, next: &NativeDirectory) -> Result<(), MountAncestorError> {
    if !same_directory(first.directory(), next.directory())? {
        return Err(MountAncestorError::Changed);
    }
    Ok(())
}

pub(super) fn checkpoint(
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(), MountAncestorError> {
    if cancel.is_cancelled() {
        Err(MountAncestorError::Cancelled)
    } else if Instant::now() >= deadline {
        Err(MountAncestorError::TimedOut)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
