//! Pending physical-parent metadata stays private until original and captured selections pass a complete frame.

use cap_fs_ext::MetadataExt as _;
use std::marker::PhantomData;
use std::ops::ControlFlow;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use super::graph::CheckedDirectories;
use super::{
    IdentityError, NativeDirectory, Selection, VerificationControl, canonical_name, directory_open,
    graph, same_directory_controlled,
};
use crate::filesystem::identity::VerificationError;

/// Captures bounded local parent steps without carrying a successful frame between additions.
pub(in crate::filesystem::identity) struct ParentSelectionWalk<'operation> {
    current: Arc<NativeDirectory>,
    target: &'operation NativeDirectory,
    departed: Vec<Arc<NativeDirectory>>,
    control: VerificationControl<'operation>,
    owner: PhantomData<Rc<()>>,
}

impl<'operation> ParentSelectionWalk<'operation> {
    /// Checks the complete original entry owner before collecting any pending metadata.
    pub(in crate::filesystem::identity) fn start(
        current: Arc<NativeDirectory>,
        target: &'operation NativeDirectory,
        control: VerificationControl<'operation>,
    ) -> Result<Self, IdentityError> {
        graph::verify_roots_controlled([current.as_ref(), target], control, |checked| {
            checked.require(&current)?;
            checked.require(target)
        })?;
        Ok(Self {
            current,
            target,
            departed: Vec::new(),
            control,
            owner: PhantomData,
        })
    }

    /// Consumes the walk, releasing a target verdict or namespace root only after final verification.
    pub(in crate::filesystem::identity) fn complete(
        mut self,
    ) -> Result<ControlFlow<(), Arc<NativeDirectory>>, IdentityError> {
        loop {
            if self.reached_target()? {
                self.finish()?;
                return Ok(ControlFlow::Break(()));
            }
            if !self.select_parent()? {
                return Ok(ControlFlow::Continue(self.finish()?));
            }
        }
    }

    /// Compares pending held objects without exposing a usable observation.
    fn reached_target(&self) -> Result<bool, IdentityError> {
        same_directory_controlled(
            self.current.directory(),
            self.target.directory(),
            self.control,
        )
    }

    /// Retains the actual next parent after both immediate child-name guards.
    fn select_parent(&mut self) -> Result<bool, IdentityError> {
        self.control.checkpoint()?;
        let Some(_) = self.current.canonical_path().parent() else {
            if self.current.canonical_path() != Path::new("/") {
                return Err(IdentityError::Changed);
            }
            return Ok(false);
        };
        self.departed
            .try_reserve(1)
            .map_err(|_| VerificationError::Storage)?;
        self.current.check_local(self.control)?;
        self.advance_after_opening()
    }

    fn advance_after_opening(&mut self) -> Result<bool, IdentityError> {
        let expected = self
            .current
            .canonical_path()
            .parent()
            .ok_or(IdentityError::Changed)?;
        let parent = match &self.current.selection {
            Selection::Child { parent, .. } => self.original_parent(parent)?,
            Selection::Ambient(_) | Selection::Parent { .. } => self.capture_parent()?,
        };
        if parent.canonical_path().as_os_str() != expected.as_os_str() {
            return Err(IdentityError::Changed);
        }
        self.current.check_local(self.control)?;
        let departed = std::mem::replace(&mut self.current, parent);
        self.departed.push(departed);
        Ok(true)
    }

    /// Releases the final original selection only after checking every departed and pending node.
    fn finish(self) -> Result<Arc<NativeDirectory>, IdentityError> {
        let roots = self
            .departed
            .iter()
            .map(AsRef::as_ref)
            .chain([self.current.as_ref(), self.target]);
        graph::verify_roots_controlled(roots, self.control, |checked| {
            for directory in &self.departed {
                checked.require(directory)?;
            }
            checked.require(&self.current)?;
            checked.require(self.target)?;
            self.recheck_relations(&checked)?;
            self.recheck_relations(&checked)
        })?;
        Ok(self.current)
    }

    fn recheck_relations(&self, checked: &CheckedDirectories<'_, '_>) -> Result<(), IdentityError> {
        let children = self.departed.iter().map(AsRef::as_ref);
        let parents = self
            .departed
            .iter()
            .skip(1)
            .map(AsRef::as_ref)
            .chain(std::iter::once(self.current.as_ref()));
        for (child, parent) in children.zip(parents) {
            parent_within(checked, child, parent)?;
        }
        checked.checkpoint()
    }

    fn capture_parent(&self) -> Result<Arc<NativeDirectory>, IdentityError> {
        let selection = Selection::Parent {
            child: Arc::clone(&self.current),
        };
        let directory = self.control.query(|| selection.open())?;
        let canonical = self.control.query(|| canonical_name(&directory))?;
        NativeDirectory::capture_named(selection, directory, canonical, self.control)
    }

    fn original_parent(
        &self,
        parent: &Arc<NativeDirectory>,
    ) -> Result<Arc<NativeDirectory>, IdentityError> {
        let selected = self
            .control
            .query(|| directory_open::parent(self.current.directory()))?;
        let canonical = self.control.query(|| canonical_name(&selected))?;
        if canonical.as_os_str() != parent.canonical_path().as_os_str()
            || !same_directory_controlled(&selected, parent.directory(), self.control)?
        {
            return Err(IdentityError::Changed);
        }
        parent.check_local(self.control)?;
        Ok(Arc::clone(parent))
    }
}

fn parent_within(
    checked: &CheckedDirectories<'_, '_>,
    child: &NativeDirectory,
    parent: &NativeDirectory,
) -> Result<super::super::Directory, IdentityError> {
    checked.require(child)?;
    checked.require(parent)?;
    if child
        .canonical_path()
        .parent()
        .is_none_or(|expected| expected.as_os_str() != parent.canonical_path().as_os_str())
    {
        return Err(IdentityError::Changed);
    }
    let selected =
        checked.query(|| directory_open::parent(child.directory()).map_err(IdentityError::from))?;
    let canonical = checked.query(|| canonical_name(&selected).map_err(IdentityError::from))?;
    if canonical.as_os_str() != parent.canonical_path().as_os_str() {
        return Err(IdentityError::Changed);
    }
    let original = checked.query(|| {
        parent
            .directory()
            .0
            .dir_metadata()
            .map_err(IdentityError::from)
    })?;
    let current = checked.query(|| selected.0.dir_metadata().map_err(IdentityError::from))?;
    if original.dev() != current.dev() || original.ino() != current.ino() {
        return Err(IdentityError::Changed);
    }
    Ok(selected)
}

#[cfg(test)]
mod tests;

pub(in crate::filesystem::identity) mod mount;

pub(in crate::filesystem::identity) mod ancestors;
