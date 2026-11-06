//! One original namespace graph brackets all segment profiles and cross-mount physical relations.

use std::path::Path;
use std::sync::Arc;

use super::{MountAncestorError, MountAncestors, NamespaceAncestors};
use crate::filesystem::identity::mount_ancestors::checks as mount_checks;
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};

/// Checks all original namespace selections around both complete local fact passes.
pub(super) fn recheck_chain(
    owner: &NamespaceAncestors,
    control: VerificationControl<'_>,
) -> Result<(), MountAncestorError> {
    graph::verify_roots_controlled(roots(owner), control, |checked| {
        facts(owner, &checked)?;
        facts(owner, &checked)
    })
}

/// Borrows every original segment selection needed by a complete namespace cut.
pub(super) fn roots(owner: &NamespaceAncestors) -> impl Iterator<Item = &NativeDirectory> {
    std::iter::once(owner.root.native.as_ref())
        .chain(owner.segments.iter().flat_map(mount_checks::roots))
}

/// Repeats all original namespace relationships and demanded profiles within the enclosing frame.
pub(super) fn facts(
    owner: &NamespaceAncestors,
    checked: &CheckedDirectories<'_, '_>,
) -> Result<(), MountAncestorError> {
    checked.checkpoint()?;
    checked.require(&owner.root.native)?;
    let first = owner.segments.first().ok_or(MountAncestorError::Changed)?;
    if !Arc::ptr_eq(&first.root, &owner.root) {
        return Err(MountAncestorError::Changed);
    }
    for segment in &owner.segments {
        mount_checks::facts(segment, checked)?;
    }
    for (child, upper) in owner.segments.iter().zip(owner.segments.iter().skip(1)) {
        require_upper(checked, child, upper)?;
    }
    let last = owner.segments.last().ok_or(MountAncestorError::Changed)?;
    checked.require(&last.point)?;
    if last.point.canonical_path() != Path::new("/")
        || last.point.canonical_path().parent().is_some()
    {
        return Err(MountAncestorError::Changed);
    }
    checked.checkpoint().map_err(MountAncestorError::from)
}

fn require_upper(
    checked: &CheckedDirectories<'_, '_>,
    child: &MountAncestors,
    upper: &MountAncestors,
) -> Result<(), MountAncestorError> {
    checked.checkpoint()?;
    if child.mount.parent_id != upper.mount.mount.id || child.mount.mount == upper.mount.mount {
        return Err(MountAncestorError::Changed);
    }
    mount_checks::require_parent(checked, &child.point, &upper.root.native, upper.mount.mount)
}

#[cfg(test)]
mod tests;
