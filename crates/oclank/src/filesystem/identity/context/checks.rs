//! One original context graph brackets namespace facts and current kernel evidence without source authority.

use std::time::Instant;

use cap_fs_ext::MetadataExt as _;
use tokio_util::sync::CancellationToken;

use super::{ContextError, ContextOrigins, NamespaceAncestors, NativeDirectory, checkpoint};
use crate::filesystem::identity::IdentityError;
use crate::filesystem::identity::name_profile::directory_mount_within;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};

/// Checks original origins and namespace relationships before and after the complete kernel pass.
pub(super) fn recheck(
    origins: &ContextOrigins,
    root: &NativeDirectory,
    ancestors: &NamespaceAncestors,
    deadline: Instant,
    cancel: &CancellationToken,
    control: VerificationControl<'_>,
) -> Result<(), ContextError> {
    checkpoint(deadline, cancel)?;
    let origins = [
        origins.repository().native.as_ref(),
        origins.worktree().native.as_ref(),
        origins.data().as_ref(),
    ];
    let roots = origins
        .into_iter()
        .chain(std::iter::once(root))
        .chain(ancestors.native_roots());
    graph::verify_roots_controlled(roots, control, |checked| {
        require_origins(&checked, origins)?;
        require_namespace_root(&checked, root, ancestors)?;
        ancestors.recheck_within(&checked, deadline, cancel)?;
        require_namespace_root(&checked, root, ancestors)?;
        require_origins(&checked, origins)
    })?;
    checkpoint(deadline, cancel)
}

fn require_origins(
    checked: &CheckedDirectories<'_, '_>,
    origins: [&NativeDirectory; 3],
) -> Result<(), ContextError> {
    for origin in origins {
        checked.require(origin)?;
    }
    Ok(())
}

fn require_namespace_root(
    checked: &CheckedDirectories<'_, '_>,
    root: &NativeDirectory,
    ancestors: &NamespaceAncestors,
) -> Result<(), ContextError> {
    let last = ancestors
        .directories()
        .last()
        .ok_or(ContextError::Changed)?;
    checked.require(root)?;
    checked.require(last)?;
    let root_metadata = checked.query(|| {
        root.directory()
            .0
            .dir_metadata()
            .map_err(IdentityError::from)
    })?;
    let last_metadata = checked.query(|| {
        last.directory()
            .0
            .dir_metadata()
            .map_err(IdentityError::from)
    })?;
    if root_metadata.dev() != last_metadata.dev()
        || root_metadata.ino() != last_metadata.ino()
        || directory_mount_within(checked, root)? != directory_mount_within(checked, last)?
    {
        return Err(ContextError::Changed);
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests;
