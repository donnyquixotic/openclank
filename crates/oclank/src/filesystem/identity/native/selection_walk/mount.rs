//! Supported mount ancestry keeps pending profile queries inside the metadata-only parent builder.

use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::Arc;

use cap_fs_ext::MetadataExt as _;

use super::{
    IdentityError, NativeDirectory, ParentSelectionWalk, VerificationControl, graph,
    same_directory_controlled,
};
use crate::filesystem::Directory;
use crate::filesystem::identity::mount_ancestors::MountAncestorError;
use crate::filesystem::identity::name_profile::{
    MountIdentity, NameProfileError, directory_mount_pending, directory_mount_within,
    opened_directory_mount_within,
};
use crate::filesystem::identity::native::graph::CheckedDirectories;

/// A single pending profile request cannot release its held directory or a usable observation.
pub(in crate::filesystem::identity) struct PendingProfile<'pending> {
    directory: &'pending Directory,
    control: VerificationControl<'pending>,
    owner: PhantomData<Rc<()>>,
}

impl PendingProfile<'_> {
    /// Invokes a fixed metadata reader, returning only current profile facts.
    pub(in crate::filesystem::identity) fn query(
        self,
        reader: fn(&Directory, VerificationControl<'_>) -> Result<MountIdentity, NameProfileError>,
    ) -> Result<MountIdentity, NameProfileError> {
        reader(self.directory, self.control)
    }
}

/// Captures every supported original ancestor and checks the complete result before returning it.
pub(in crate::filesystem::identity) fn collect(
    root: Arc<NativeDirectory>,
    point: &NativeDirectory,
    wanted: MountIdentity,
    control: VerificationControl<'_>,
    mut check: impl FnMut() -> Result<(), MountAncestorError>,
) -> Result<Vec<Arc<NativeDirectory>>, MountAncestorError> {
    check()?;
    graph::verify_roots_controlled([root.as_ref(), point], control, |checked| {
        require_mount(&checked, &root, wanted)?;
        require_mount(&checked, point, wanted)?;
        require_mount(&checked, &root, wanted)?;
        require_mount(&checked, point, wanted)
    })
    .map_err(profile_error)?;
    let mut walk = ParentSelectionWalk {
        current: root,
        target: point,
        departed: Vec::new(),
        control,
        owner: PhantomData,
    };
    loop {
        walk.control.checkpoint()?;
        walk.current
            .check_local(control)
            .map_err(NameProfileError::from)?;
        if directory_mount_pending(PendingProfile {
            directory: walk.current.directory(),
            control,
            owner: PhantomData,
        })? != wanted
        {
            return Err(MountAncestorError::Changed);
        }
        let reached =
            same_directory_controlled(walk.current.directory(), point.directory(), control)?;
        walk.departed.try_reserve(1)?;
        if reached {
            walk.current
                .check_local(control)
                .map_err(NameProfileError::from)?;
            break;
        }
        if !walk.advance_after_opening()? {
            return Err(MountAncestorError::Changed);
        }
        check()?;
    }
    finish(walk, wanted)
}

fn finish(
    mut walk: ParentSelectionWalk<'_>,
    wanted: MountIdentity,
) -> Result<Vec<Arc<NativeDirectory>>, MountAncestorError> {
    let roots = walk
        .departed
        .iter()
        .map(AsRef::as_ref)
        .chain([walk.current.as_ref(), walk.target]);
    graph::verify_roots_controlled(roots, walk.control, |checked| {
        facts(&walk, &checked, wanted)?;
        facts(&walk, &checked, wanted)
    })?;
    walk.departed.push(walk.current);
    Ok(walk.departed)
}

fn facts(
    walk: &ParentSelectionWalk<'_>,
    checked: &CheckedDirectories<'_, '_>,
    wanted: MountIdentity,
) -> Result<(), MountAncestorError> {
    checked.require(&walk.current)?;
    checked.require(walk.target)?;
    recheck_relations(walk, checked, wanted)?;
    for directory in walk
        .departed
        .iter()
        .map(AsRef::as_ref)
        .chain([walk.current.as_ref(), walk.target])
    {
        require_mount(checked, directory, wanted)?;
    }
    let current = checked.query(|| {
        walk.current
            .directory()
            .0
            .dir_metadata()
            .map_err(IdentityError::from)
    })?;
    let point = checked.query(|| {
        walk.target
            .directory()
            .0
            .dir_metadata()
            .map_err(IdentityError::from)
    })?;
    if current.dev() != point.dev() || current.ino() != point.ino() {
        return Err(MountAncestorError::Changed);
    }
    checked.checkpoint().map_err(MountAncestorError::from)
}

fn recheck_relations(
    walk: &ParentSelectionWalk<'_>,
    checked: &CheckedDirectories<'_, '_>,
    wanted: MountIdentity,
) -> Result<(), MountAncestorError> {
    let children = walk.departed.iter().map(AsRef::as_ref);
    let parents = walk
        .departed
        .iter()
        .skip(1)
        .map(AsRef::as_ref)
        .chain(std::iter::once(walk.current.as_ref()));
    for (child, parent) in children.zip(parents) {
        let selected = super::parent_within(checked, child, parent)?;
        if opened_directory_mount_within(checked, &selected)? != wanted {
            return Err(MountAncestorError::Changed);
        }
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

fn profile_error(error: MountAncestorError) -> MountAncestorError {
    match error {
        MountAncestorError::Identity(identity) => NameProfileError::from(identity).into(),
        other => other,
    }
}

#[cfg(test)]
mod tests;
