//! Directory identity anchors and fully stamped leaves retain the same initially held child object.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use rustix::fs::{FileType, Stat};
use tokio_util::sync::CancellationToken;

use super::{
    EntryError, LookupStage, NativeDirectory, Procfs, SelectedEntry, VerificationControl,
    copy_bytes, entry_path, lookup_error, open_entry, require_name, same_metadata,
};

/// A directory name/object anchor or a fully stamped non-directory observation.
///
/// Directory protection and change observations belong to the separate installation/context
/// profile; generic identity selection does not freeze unrelated directory contents.
pub(crate) enum SelectedComponent<'kernel> {
    Directory(Arc<NativeDirectory>),
    Leaf(Box<SelectedLeaf<'kernel>>),
}

/// An original held entry whose kind is not a directory.
pub(crate) struct SelectedLeaf<'kernel>(SelectedEntry<'kernel>);

impl<'kernel> SelectedLeaf<'kernel> {
    /// Transfers the retained entry without cloning its descriptor or original parent.
    pub(crate) fn into_entry(self: Box<Self>) -> SelectedEntry<'kernel> {
        self.0
    }
}

struct InitialChild {
    name: OsString,
    path: PathBuf,
    descriptor: OwnedFd,
    metadata: Stat,
}

impl NativeDirectory {
    /// Selects a child for traversal without treating directory contents as identity metadata.
    ///
    /// Both handoffs compare the initially held object. Missing lookup remains an error,
    /// and this selection supplies no namespace, protection or command authority.
    pub(crate) fn select_component<'kernel>(
        self: &Arc<Self>,
        name: &OsStr,
        kernel: &'kernel Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<SelectedComponent<'kernel>, EntryError> {
        self.select_component_with(name, kernel, deadline, cancel, || Ok(()))
    }

    /// Selects fixed metadata under the enclosing operation's original native controls.
    pub(in crate::filesystem::identity) fn select_component_under<'kernel>(
        self: &Arc<Self>,
        name: &OsStr,
        kernel: &'kernel Procfs,
        control: VerificationControl<'_>,
    ) -> Result<SelectedComponent<'kernel>, EntryError> {
        self.select_component_controlled(name, kernel, control, || Ok(()))
    }

    fn select_component_with<'kernel>(
        self: &Arc<Self>,
        name: &OsStr,
        kernel: &'kernel Procfs,
        deadline: Instant,
        cancel: &CancellationToken,
        after_metadata: impl FnOnce() -> Result<(), EntryError>,
    ) -> Result<SelectedComponent<'kernel>, EntryError> {
        self.select_component_controlled(
            name,
            kernel,
            VerificationControl::bounded(deadline, cancel),
            after_metadata,
        )
    }

    fn select_component_controlled<'kernel>(
        self: &Arc<Self>,
        name: &OsStr,
        kernel: &'kernel Procfs,
        control: VerificationControl<'_>,
        after_metadata: impl FnOnce() -> Result<(), EntryError>,
    ) -> Result<SelectedComponent<'kernel>, EntryError> {
        control.checkpoint()?;
        require_name(name)?;
        let path = entry_path(self.canonical_path(), name)?;
        let name = copy_bytes(name.as_bytes())?;
        self.recheck_controlled(control)?;
        let descriptor = control.query_owner(|| {
            open_entry(self, &name).map_err(|error| lookup_error(error, LookupStage::Initial))
        })?;
        let metadata = control.query(|| rustix::fs::fstat(&descriptor).map_err(io::Error::from))?;
        let initial = InitialChild {
            name,
            path,
            descriptor,
            metadata,
        };
        after_metadata()?;
        control.checkpoint()?;
        if FileType::from_raw_mode(initial.metadata.st_mode) == FileType::Directory {
            initial
                .bind_directory(self, kernel, control)
                .map(SelectedComponent::Directory)
        } else {
            initial
                .bind_leaf(self, kernel, control)
                .map(Box::new)
                .map(SelectedComponent::Leaf)
        }
    }
}

impl InitialChild {
    fn bind_directory(
        self,
        parent: &Arc<NativeDirectory>,
        kernel: &Procfs,
        control: VerificationControl<'_>,
    ) -> Result<Arc<NativeDirectory>, EntryError> {
        let directory = parent.open_child_controlled(&self.name, control)?;
        let observed = control
            .query(|| rustix::fs::fstat(&directory.directory().0).map_err(io::Error::from))?;
        if self.metadata.st_dev != observed.st_dev
            || self.metadata.st_ino != observed.st_ino
            || FileType::from_raw_mode(observed.st_mode) != FileType::Directory
        {
            return Err(EntryError::Changed);
        }
        require_kernel_name(&self.descriptor, &self.path, kernel, control)?;
        require_kernel_name(&directory.directory().0, &self.path, kernel, control)?;
        parent.recheck_controlled(control)?;
        directory.recheck_controlled(control)?;
        require_kernel_name(&self.descriptor, &self.path, kernel, control)?;
        control.checkpoint()?;
        Ok(directory)
    }

    fn bind_leaf<'kernel>(
        self,
        parent: &Arc<NativeDirectory>,
        kernel: &'kernel Procfs,
        control: VerificationControl<'_>,
    ) -> Result<SelectedLeaf<'kernel>, EntryError> {
        let entry = match parent.select_entry_controlled(&self.name, kernel, control) {
            Err(EntryError::ChildMissing) => return Err(EntryError::Changed),
            other => other?,
        };
        if !same_metadata(&self.metadata, &entry.metadata) {
            return Err(EntryError::Changed);
        }
        require_kernel_name(&self.descriptor, &self.path, kernel, control)?;
        entry.recheck_controlled(
            control,
            || open_entry(&entry.parent, &entry.name),
            || Ok(()),
        )?;
        control.checkpoint()?;
        Ok(SelectedLeaf(entry))
    }
}

fn require_kernel_name(
    descriptor: &impl AsFd,
    expected: &Path,
    kernel: &Procfs,
    control: VerificationControl<'_>,
) -> Result<(), EntryError> {
    if kernel
        .descriptor_name_controlled(descriptor, control)?
        .as_os_str()
        != expected.as_os_str()
    {
        return Err(EntryError::Changed);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
