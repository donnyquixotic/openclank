//! Retained child selections compare a fresh no-follow object and mount view inside their complete original graph.

use super::{
    Directory, NativeDirectory, Selection, directory_open, graph, same_directory_controlled,
};
use crate::filesystem::identity::entry::EntryError;
use crate::filesystem::identity::name_profile::{NameProfileError, opened_directory_mount_within};
use crate::filesystem::identity::procfs::Procfs;
use crate::filesystem::identity::procfs::entry::CheckedDescriptorNames;
use std::ffi::OsStr;
use std::io;
use std::sync::Arc;

impl NativeDirectory {
    /// Requires the exact original parent allocation and native component, before native work.
    pub(in crate::filesystem::identity) fn require_child_recipe(
        &self,
        parent: &Arc<Self>,
        name: &OsStr,
    ) -> Result<(), EntryError> {
        match &self.selection {
            Selection::Child {
                parent: original,
                name: component,
            } if Arc::ptr_eq(parent, original) && component == name => Ok(()),
            Selection::Ambient(_) | Selection::Parent { .. } | Selection::Child { .. } => {
                Err(EntryError::Changed)
            }
        }
    }

    /// Verifies the current named directory without replacing the original child observation.
    pub(in crate::filesystem::identity) fn recheck_child_with_names(
        &self,
        parent: &Arc<Self>,
        name: &OsStr,
        kernel: &Procfs,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), EntryError> {
        self.require_child_recipe(parent, name)?;
        invocation.require(kernel)?;
        graph::verify_roots_controlled([parent.as_ref(), self], invocation.controls(), |checked| {
            let current = checked
                .query(|| directory_open::child(parent.directory(), name).map_err(lookup_error))?;
            self.require_names(&current, kernel, invocation)?;
            let first =
                opened_directory_mount_within(&checked, self.directory()).map_err(profile_error)?;
            let second =
                opened_directory_mount_within(&checked, &current).map_err(profile_error)?;
            if first != second
                || !same_directory_controlled(self.directory(), &current, invocation.controls())?
            {
                return Err(EntryError::Changed);
            }
            if opened_directory_mount_within(&checked, self.directory()).map_err(profile_error)?
                != first
                || opened_directory_mount_within(&checked, &current).map_err(profile_error)?
                    != second
            {
                return Err(EntryError::Changed);
            }
            self.require_names(&current, kernel, invocation)
        })
    }

    fn require_names(
        &self,
        current: &Directory,
        kernel: &Procfs,
        invocation: &CheckedDescriptorNames<'_, '_>,
    ) -> Result<(), EntryError> {
        for directory in [self.directory(), current] {
            if invocation.read(kernel, &directory.0)?.as_os_str()
                != self.canonical_path().as_os_str()
            {
                return Err(EntryError::Changed);
            }
        }
        Ok(())
    }
}

fn lookup_error(error: io::Error) -> EntryError {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => EntryError::Changed,
        _ => error.into(),
    }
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
