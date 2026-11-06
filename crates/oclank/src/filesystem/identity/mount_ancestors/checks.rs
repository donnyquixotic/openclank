//! Original mount-chain identities bracket local profiles and physical relations in one borrowed frame.

use std::io;
use std::os::unix::ffi::OsStrExt as _;

use cap_fs_ext::MetadataExt as _;

use super::{MountAncestorError, MountAncestors};
use crate::filesystem::identity::name_profile::{
    MountIdentity, directory_mount_within, opened_directory_mount_within,
};
use crate::filesystem::identity::native::NativeDirectory;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::graph::{self, CheckedDirectories};
use crate::filesystem::identity::{IdentityError, canonical_name, directory_open};

/// Checks every original native dependency around both local fact passes.
pub(super) fn recheck_chain(
    owner: &MountAncestors,
    control: VerificationControl<'_>,
) -> Result<(), MountAncestorError> {
    graph::verify_roots_controlled(roots(owner), control, |checked| {
        facts(owner, &checked)?;
        facts(owner, &checked)
    })
}

/// Borrows every explicitly retained mount-chain selection for an enclosing owner.
pub(super) fn roots(owner: &MountAncestors) -> impl Iterator<Item = &NativeDirectory> {
    std::iter::once(owner.root.native.as_ref())
        .chain(std::iter::once(owner.point.as_ref()))
        .chain(owner.ancestors.iter().map(AsRef::as_ref))
}

/// Repeats the original profiles, endpoints and physical relations inside an enclosing frame.
pub(super) fn facts(
    owner: &MountAncestors,
    checked: &CheckedDirectories<'_, '_>,
) -> Result<(), MountAncestorError> {
    checked.checkpoint()?;
    checked.require(&owner.root.native)?;
    checked.require(&owner.point)?;
    if owner.point.canonical_path().as_os_str().as_bytes() != owner.mount.mount_point {
        return Err(MountAncestorError::Changed);
    }
    require_mount(checked, &owner.point, owner.mount.mount)?;
    let first = owner.ancestors.first().ok_or(MountAncestorError::Changed)?;
    let last = owner.ancestors.last().ok_or(MountAncestorError::Changed)?;
    same_object(checked, first, &owner.root.native)?;
    same_object(checked, last, &owner.point)?;
    for ancestor in &owner.ancestors {
        require_mount(checked, ancestor, owner.mount.mount)?;
    }
    for (child, parent) in owner.ancestors.iter().zip(owner.ancestors.iter().skip(1)) {
        require_parent(checked, child, parent, owner.mount.mount)?;
    }
    checked.checkpoint().map_err(MountAncestorError::from)
}

fn require_mount(
    checked: &CheckedDirectories<'_, '_>,
    directory: &NativeDirectory,
    wanted: MountIdentity,
) -> Result<(), MountAncestorError> {
    if directory_mount_within(checked, directory)? != wanted {
        return Err(MountAncestorError::Changed);
    }
    Ok(())
}

fn same_object(
    checked: &CheckedDirectories<'_, '_>,
    first: &NativeDirectory,
    second: &NativeDirectory,
) -> Result<(), MountAncestorError> {
    checked.require(first)?;
    checked.require(second)?;
    let first = native_query(checked, || first.directory().0.dir_metadata())?;
    let second = native_query(checked, || second.directory().0.dir_metadata())?;
    if first.dev() != second.dev() || first.ino() != second.ino() {
        return Err(MountAncestorError::Changed);
    }
    Ok(())
}

/// Reopens the original child's physical parent and compares its original name, object and mount.
pub(super) fn require_parent(
    checked: &CheckedDirectories<'_, '_>,
    child: &NativeDirectory,
    parent: &NativeDirectory,
    wanted: MountIdentity,
) -> Result<(), MountAncestorError> {
    checked.checkpoint()?;
    checked.require(child)?;
    checked.require(parent)?;
    let expected = child
        .canonical_path()
        .parent()
        .ok_or(MountAncestorError::Changed)?;
    if expected.as_os_str() != parent.canonical_path().as_os_str() {
        return Err(MountAncestorError::Changed);
    }
    let selected = native_query(checked, || directory_open::parent(child.directory()))?;
    let canonical = native_query(checked, || canonical_name(&selected))?;
    if canonical.as_os_str() != expected.as_os_str() {
        return Err(IdentityError::Changed.into());
    }
    let original = native_query(checked, || parent.directory().0.dir_metadata())?;
    let current = native_query(checked, || selected.0.dir_metadata())?;
    if original.dev() != current.dev()
        || original.ino() != current.ino()
        || opened_directory_mount_within(checked, &selected)? != wanted
    {
        return Err(MountAncestorError::Changed);
    }
    Ok(())
}

fn native_query<T>(
    checked: &CheckedDirectories<'_, '_>,
    query: impl FnOnce() -> io::Result<T>,
) -> Result<T, MountAncestorError> {
    checked
        .query(|| query().map_err(IdentityError::from))
        .map_err(MountAncestorError::from)
}

#[cfg(test)]
mod tests;
