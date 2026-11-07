//! Exact original selections retain child and physical-parent recipes without sharing entry observations.

use super::super::{
    EntryError, NativeDirectory, PresentPathError, Procfs, SelectedComponent, VerificationControl,
};
use crate::filesystem::identity::name_profile::{NameProfileError, opened_directory_mount_within};
use crate::filesystem::identity::native::{graph, same_directory_controlled};
use oclank_core::record::MAX_IDENTITY_PATH_BYTES;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

struct OriginalDirectory(Arc<NativeDirectory>);

impl PartialEq for OriginalDirectory {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for OriginalDirectory {}
impl Hash for OriginalDirectory {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

#[derive(Eq, PartialEq, Hash)]
struct ChildRecipe {
    parent: OriginalDirectory,
    name: OsString,
}

/// Recipes retain every key's original allocation until the collection attempt ends.
pub(super) struct DirectoryRecipes {
    children: HashMap<ChildRecipe, Arc<NativeDirectory>>,
    parents: HashMap<OriginalDirectory, Option<Arc<NativeDirectory>>>,
}

impl DirectoryRecipes {
    pub(super) fn new() -> Self {
        Self {
            children: HashMap::new(),
            parents: HashMap::new(),
        }
    }

    pub(super) fn component<'kernel>(
        &mut self,
        parent: &Arc<NativeDirectory>,
        name: &OsStr,
        kernel: &'kernel Procfs,
        control: VerificationControl<'_>,
    ) -> Result<SelectedComponent<'kernel>, PresentPathError> {
        control.checkpoint().map_err(EntryError::from)?;
        let key = ChildRecipe::new(parent, name)?;
        if let Some(original) = self.children.get(&key) {
            original
                .recheck_controlled(control)
                .map_err(EntryError::from)?;
            let selected = match parent.select_component_under(name, kernel, control) {
                Err(EntryError::ChildMissing) => return Err(EntryError::Changed.into()),
                other => other?,
            };
            let SelectedComponent::Directory(current) = selected else {
                return Err(EntryError::Changed.into());
            };
            require_original_object(original, &current, control)?;
            return Ok(SelectedComponent::Directory(Arc::clone(original)));
        }
        let selected = parent.select_component_under(name, kernel, control)?;
        if let SelectedComponent::Directory(directory) = &selected {
            self.children
                .try_reserve(1)
                .map_err(|_| PresentPathError::Storage)?;
            self.children.insert(key, Arc::clone(directory));
        }
        Ok(selected)
    }
}

mod parents;

impl ChildRecipe {
    fn new(parent: &Arc<NativeDirectory>, name: &OsStr) -> Result<Self, PresentPathError> {
        if name.len() > MAX_IDENTITY_PATH_BYTES {
            return Err(EntryError::TooLong.into());
        }
        let mut retained = OsString::new();
        retained
            .try_reserve_exact(name.len())
            .map_err(|_| PresentPathError::Storage)?;
        retained.push(name);
        Ok(Self {
            parent: OriginalDirectory(Arc::clone(parent)),
            name: retained,
        })
    }
}

fn require_original_object(
    original: &NativeDirectory,
    current: &NativeDirectory,
    control: VerificationControl<'_>,
) -> Result<(), PresentPathError> {
    graph::verify_roots_controlled([original, current], control, |checked| {
        if original.canonical_path().as_os_str() != current.canonical_path().as_os_str() {
            return Err(EntryError::Changed.into());
        }
        let first =
            opened_directory_mount_within(&checked, original.directory()).map_err(profile_error)?;
        let second =
            opened_directory_mount_within(&checked, current.directory()).map_err(profile_error)?;
        if first != second
            || !same_directory_controlled(original.directory(), current.directory(), control)?
        {
            return Err(EntryError::Changed.into());
        }
        if opened_directory_mount_within(&checked, original.directory()).map_err(profile_error)?
            != first
            || opened_directory_mount_within(&checked, current.directory())
                .map_err(profile_error)?
                != second
        {
            return Err(EntryError::Changed.into());
        }
        Ok(())
    })
}

fn profile_error(error: NameProfileError) -> EntryError {
    match error {
        NameProfileError::Identity(error) => error.into(),
        NameProfileError::Io(error) => error.into(),
        NameProfileError::Changed => EntryError::Changed,
        NameProfileError::Unsupported | NameProfileError::WrongKind => EntryError::Parent,
    }
}

#[cfg(test)]
mod tests;
