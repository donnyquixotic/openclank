//! Each outside sync request retains one physical chain and rechecks its complete original owner around every effect.

use std::marker::PhantomData;
use std::path::Path;
use std::sync::Arc;

use super::{
    IdentityError, NativeDirectory, ParentSelectionWalk, VerificationControl, graph, parent_within,
    same_directory_controlled,
};
use crate::filesystem::identity::VerificationError;
use crate::filesystem::identity::native::graph::CheckedDirectories;
use crate::filesystem::identity::native::sync_directory_controlled;
use crate::filesystem::identity::outside::{OutsideDirectory, OutsideError};

/// One request's original outside owner, namespace root and child-before-parent selections.
pub(in crate::filesystem::identity) struct OutsideAncestorPlan<'owner> {
    owner: &'owner OutsideDirectory,
    root: Arc<NativeDirectory>,
    directories: Vec<Arc<NativeDirectory>>,
}

impl<'owner> OutsideAncestorPlan<'owner> {
    /// Collects pending local parent steps and releases the plan only after complete verification.
    pub(in crate::filesystem::identity) fn collect(
        owner: &'owner OutsideDirectory,
        control: VerificationControl<'_>,
    ) -> Result<Self, OutsideError> {
        owner.recheck_controlled(control)?;
        let plan = Self::collect_pending(owner, control)?;
        plan.verify(control)?;
        Ok(plan)
    }

    /// Collects retained metadata without establishing a completed outside or enclosing-owner check.
    ///
    /// The complete owner must verify this plan before any effect or release as a usable plan.
    pub(in crate::filesystem::identity) fn collect_pending(
        owner: &'owner OutsideDirectory,
        control: VerificationControl<'_>,
    ) -> Result<Self, OutsideError> {
        let root = NativeDirectory::open_controlled(Path::new("/"), control)?;
        let mut walk = ParentSelectionWalk {
            current: Arc::clone(owner.native_selection()),
            target: &root,
            departed: Vec::new(),
            control,
            owner: PhantomData,
        };
        while walk.current.canonical_path() != Path::new("/") {
            if !walk.select_parent()? {
                return Err(IdentityError::Changed.into());
            }
        }
        if !walk.reached_target()? {
            return Err(IdentityError::Changed.into());
        }
        walk.departed
            .try_reserve(1)
            .map_err(|_| IdentityError::from(VerificationError::Storage))?;
        let ParentSelectionWalk {
            mut departed,
            current,
            ..
        } = walk;
        departed.push(current);
        Ok(Self {
            owner,
            root,
            directories: departed,
        })
    }

    /// Borrows this request's retained child-before-parent sequence without completing checks.
    pub(in crate::filesystem::identity) fn directories(
        &self,
    ) -> impl Iterator<Item = &NativeDirectory> {
        self.directories.iter().map(AsRef::as_ref)
    }

    /// Synchronizes each original directory with fresh complete plan checks on both sides.
    pub(in crate::filesystem::identity) fn sync_all(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), OutsideError> {
        self.sync_with(control, |directory| {
            sync_directory_controlled(directory.directory(), control)
        })
    }

    /// Brackets each existing synchronous effect callback without lending any verification frame.
    pub(in crate::filesystem::identity) fn sync_with(
        &self,
        control: VerificationControl<'_>,
        mut synchronize: impl FnMut(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<(), OutsideError> {
        for directory in &self.directories {
            self.verify(control)?;
            control.checkpoint()?;
            synchronize(directory)?;
            control.checkpoint()?;
            self.verify(control)?;
        }
        self.verify(control)
    }

    fn verify(&self, control: VerificationControl<'_>) -> Result<(), OutsideError> {
        graph::verify_roots_controlled(self.dependencies(), control, |checked| {
            self.recheck_within(&checked)
        })
    }

    /// Borrows this request's complete original owner, namespace root and retained chain.
    pub(in crate::filesystem::identity) fn dependencies(
        &self,
    ) -> impl Iterator<Item = &NativeDirectory> {
        self.owner
            .dependencies()
            .into_iter()
            .chain(std::iter::once(self.root.as_ref()))
            .chain(self.directories.iter().map(AsRef::as_ref))
    }

    /// Checks every original physical relation and outside facet within this exact native frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<(), OutsideError> {
        checked.require(&self.root)?;
        for pair in self.directories.windows(2) {
            parent_within(checked, &pair[0], &pair[1])?;
        }
        for directory in &self.directories {
            self.owner.recheck_ancestor_within(directory, checked)?;
        }
        self.check_root(checked)?;
        self.check_root(checked)?;
        for directory in self.directories.iter().rev() {
            self.owner.recheck_ancestor_within(directory, checked)?;
        }
        for pair in self.directories.windows(2).rev() {
            parent_within(checked, &pair[0], &pair[1])?;
        }
        Ok(())
    }

    fn check_root(&self, checked: &CheckedDirectories<'_, '_>) -> Result<(), IdentityError> {
        let terminal = self.directories.last().ok_or(IdentityError::Changed)?;
        checked.require(terminal)?;
        checked.require(&self.root)?;
        if terminal.canonical_path() != Path::new("/")
            || !same_directory_controlled(
                terminal.directory(),
                self.root.directory(),
                checked.controls(),
            )?
        {
            return Err(IdentityError::Changed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

pub(in crate::filesystem::identity) mod private;
