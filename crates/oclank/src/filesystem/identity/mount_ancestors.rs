//! Original worktree and mount-root observations retain physical parents without granting access.

use std::collections::TryReserveError;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;

use super::mount_table::MountEntry;
#[cfg(test)]
use super::name_profile::directory_mount;
use super::name_profile::{MountIdentity, NameProfileError, directory_mount_controlled};
use super::native::control::VerificationControl;
use super::native::{NativeDirectory, same_directory_controlled};
use super::procfs::{Procfs, ProcfsError};
use super::{DirectoryIdentity, IdentityError, VerificationError};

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
        root.native.recheck_controlled(control)?;
        let wanted = directory_mount_controlled(&root.native, control)?;
        let kernel = Procfs::open_controlled(control)?;
        let mount = kernel.read_table(wanted, deadline, cancel)?;
        let point = NativeDirectory::open_controlled(
            Path::new(OsStr::from_bytes(&mount.mount_point)),
            control,
        )?;
        require_mount_controlled(&point, wanted, control)?;
        if point.canonical_path().as_os_str().as_bytes() != mount.mount_point {
            return Err(MountAncestorError::Changed);
        }
        let ancestors = collect_ancestors_controlled(
            Arc::clone(&root.native),
            &point,
            wanted,
            control,
            || checkpoint(deadline, cancel),
        )?;
        let result = Self {
            root,
            kernel,
            mount,
            point,
            ancestors,
        };
        result.recheck_controlled(deadline, cancel, control)?;
        Ok(result)
    }

    /// Repeats original-name, physical-parent and complete current-kernel checks.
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
        if self.kernel.read_table(self.mount.mount, deadline, cancel)? != self.mount {
            return Err(MountAncestorError::Changed);
        }
        self.recheck_chain_controlled(control)
    }

    #[cfg(test)]
    fn recheck_chain(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), MountAncestorError> {
        self.recheck_chain_controlled(VerificationControl::bounded(deadline, cancel))
    }

    fn recheck_chain_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), MountAncestorError> {
        control.checkpoint()?;
        self.root.native.recheck_controlled(control)?;
        self.point.recheck_controlled(control)?;
        if self.point.canonical_path().as_os_str().as_bytes() != self.mount.mount_point {
            return Err(MountAncestorError::Changed);
        }
        require_mount_controlled(&self.point, self.mount.mount, control)?;
        let first = self.ancestors.first().ok_or(MountAncestorError::Changed)?;
        let last = self.ancestors.last().ok_or(MountAncestorError::Changed)?;
        require_same_controlled(first, &self.root.native, control)?;
        require_same_controlled(last, &self.point, control)?;
        for held in &self.ancestors {
            control.checkpoint()?;
            require_mount_controlled(held, self.mount.mount, control)?;
        }
        for (child, parent) in self.ancestors.iter().zip(self.ancestors.iter().skip(1)) {
            control.checkpoint()?;
            let actual = child
                .parent_controlled(control)?
                .ok_or(MountAncestorError::Changed)?;
            require_mount_controlled(&actual, self.mount.mount, control)?;
            require_same_controlled(&actual, parent, control)?;
        }
        control.checkpoint().map_err(MountAncestorError::from)
    }
}

#[cfg(test)]
fn collect_ancestors(
    current: Arc<NativeDirectory>,
    point: &NativeDirectory,
    wanted: MountIdentity,
    check: impl FnMut() -> Result<(), MountAncestorError>,
) -> Result<Vec<Arc<NativeDirectory>>, MountAncestorError> {
    collect_ancestors_controlled(
        current,
        point,
        wanted,
        VerificationControl::unbounded(),
        check,
    )
}

fn collect_ancestors_controlled(
    mut current: Arc<NativeDirectory>,
    point: &NativeDirectory,
    wanted: MountIdentity,
    control: VerificationControl<'_>,
    mut check: impl FnMut() -> Result<(), MountAncestorError>,
) -> Result<Vec<Arc<NativeDirectory>>, MountAncestorError> {
    let mut ancestors = Vec::new();
    loop {
        check()?;
        require_mount_controlled(&current, wanted, control)?;
        let reached = same_directory_controlled(current.directory(), point.directory(), control)?;
        let parent = if reached {
            None
        } else {
            Some(
                current
                    .parent_controlled(control)?
                    .ok_or(MountAncestorError::Changed)?,
            )
        };
        ancestors.try_reserve(1)?;
        ancestors.push(current);
        match parent {
            Some(next) => current = next,
            None => return Ok(ancestors),
        }
    }
}

#[cfg(test)]
fn require_mount(
    directory: &NativeDirectory,
    expected: MountIdentity,
) -> Result<(), MountAncestorError> {
    require_mount_controlled(directory, expected, VerificationControl::unbounded())
}

fn require_mount_controlled(
    directory: &NativeDirectory,
    expected: MountIdentity,
    control: VerificationControl<'_>,
) -> Result<(), MountAncestorError> {
    if directory_mount_controlled(directory, control)? != expected {
        return Err(MountAncestorError::Changed);
    }
    Ok(())
}

#[cfg(test)]
fn require_same(first: &NativeDirectory, next: &NativeDirectory) -> Result<(), MountAncestorError> {
    require_same_controlled(first, next, VerificationControl::unbounded())
}

fn require_same_controlled(
    first: &NativeDirectory,
    next: &NativeDirectory,
    control: VerificationControl<'_>,
) -> Result<(), MountAncestorError> {
    if !same_directory_controlled(first.directory(), next.directory(), control)? {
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
