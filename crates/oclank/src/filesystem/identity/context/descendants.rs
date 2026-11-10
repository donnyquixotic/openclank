//! Directory contexts keep native floors live during descent without content or absence authority.

use std::ffi::OsStr;
use std::sync::Arc;
use std::time::Instant;

use oclank_core::permissions::{matches_builtin_secret_component, matches_builtin_secret_pair};
use tokio_util::sync::CancellationToken;

use super::{ContextError, ContextObservation, checkpoint};
use crate::filesystem::identity::IdentityError;
#[cfg(test)]
use crate::filesystem::identity::name_profile::directory_mount;
use crate::filesystem::identity::name_profile::{MountIdentity, directory_mount_controlled};
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::{
    NativeDirectory, require_child_name, same_directory_controlled,
};

pub(crate) mod entries;
pub(crate) mod link;
pub(crate) mod missing;
pub(crate) mod regular;
pub(crate) mod write;

/// A directory floor result; an excluded ancestor cannot produce a descendant context.
pub(crate) enum DirectoryContext<'root> {
    Excluded,
    NotExcluded(ContextDirectory<'root>),
}

/// An original no-follow directory selection bound to one root's metadata observation.
pub(crate) struct ContextDirectory<'root> {
    root: &'root ContextObservation,
    native: Arc<NativeDirectory>,
    inside_repository: bool,
}

impl ContextObservation {
    /// Starts metadata-only descent at the original worktree after complete root rechecks.
    pub(crate) fn directory(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<ContextDirectory<'_>, ContextError> {
        self.recheck(deadline, cancel)?;
        Ok(ContextDirectory {
            root: self,
            native: Arc::clone(&self.origins.worktree().native),
            inside_repository: self.inside_repository,
        })
    }
}

impl<'root> ContextDirectory<'root> {
    /// Selects one actual child directory; file bodies and source admission remain separate.
    pub(crate) fn select_directory(
        &self,
        name: &OsStr,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<DirectoryContext<'root>, ContextError> {
        self.select_directory_controlled(
            name,
            deadline,
            cancel,
            VerificationControl::bounded(deadline, cancel),
        )
    }

    fn select_directory_controlled(
        &self,
        name: &OsStr,
        deadline: Instant,
        cancel: &CancellationToken,
        control: VerificationControl<'_>,
    ) -> Result<DirectoryContext<'root>, ContextError> {
        self.recheck(deadline, cancel)?;
        normal_name(name)?;
        checkpoint(deadline, cancel)?;
        if fixed_name(self.native.canonical_path().file_name(), name) {
            return Ok(DirectoryContext::Excluded);
        }
        let native = self.native.open_child_controlled(name, control)?;
        let inside_repository = self.inside_repository
            || same_directory_controlled(
                native.directory(),
                self.root.origins.repository().directory(),
                control,
            )?;
        if same_directory_controlled(
            native.directory(),
            self.root.origins.data().directory(),
            control,
        )? || (!inside_repository && name.as_encoded_bytes().eq_ignore_ascii_case(b".oclank"))
        {
            self.recheck(deadline, cancel)?;
            native.recheck_controlled(control)?;
            checkpoint(deadline, cancel)?;
            return Ok(DirectoryContext::Excluded);
        }
        let selected = ContextDirectory {
            root: self.root,
            native,
            inside_repository,
        };
        selected.recheck(deadline, cancel)?;
        Ok(DirectoryContext::NotExcluded(selected))
    }

    /// Checks prospective missing names without proving absence or granting creation.
    ///
    /// Names cannot enter R by spelling alone; actual existing directories use native selection.
    pub(crate) fn excludes_missing_names<'a>(
        &self,
        names: impl IntoIterator<Item = &'a OsStr>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<bool, ContextError> {
        self.recheck(deadline, cancel)?;
        let mut previous = self.native.canonical_path().file_name();
        for name in names {
            checkpoint(deadline, cancel)?;
            normal_name(name)?;
            if fixed_name(previous, name)
                || (!self.inside_repository
                    && name.as_encoded_bytes().eq_ignore_ascii_case(b".oclank"))
            {
                self.recheck(deadline, cancel)?;
                return Ok(true);
            }
            previous = Some(name);
        }
        self.recheck(deadline, cancel)?;
        Ok(false)
    }

    /// Borrows the same selected directory for subsequent checked metadata acquisition.
    pub(crate) const fn native(&self) -> &Arc<NativeDirectory> {
        &self.native
    }

    /// Rechecks every original directory, name profile and mount between this node and W.
    pub(crate) fn recheck(
        &self,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), ContextError> {
        let control = VerificationControl::bounded(deadline, cancel);
        self.recheck_chain(control)?;
        self.root.recheck(deadline, cancel)?;
        self.recheck_chain(control)
    }

    fn recheck_chain(&self, control: VerificationControl<'_>) -> Result<(), ContextError> {
        control.checkpoint()?;
        let wanted = directory_mount_controlled(&self.root.origins.worktree().native, control)?;
        let mut current = Arc::clone(&self.native);
        loop {
            control.checkpoint()?;
            current.recheck_controlled(control)?;
            require_mount_controlled(&current, wanted, control)?;
            if same_directory_controlled(
                current.directory(),
                self.root.origins.worktree().directory(),
                control,
            )? {
                break;
            }
            current = current
                .parent_controlled(control)?
                .ok_or(ContextError::Changed)?;
        }
        Ok(control.checkpoint()?)
    }
}

#[cfg(test)]
fn require_mount(directory: &NativeDirectory, wanted: MountIdentity) -> Result<(), ContextError> {
    require_mount_controlled(directory, wanted, VerificationControl::unbounded())
}

fn require_mount_controlled(
    directory: &NativeDirectory,
    wanted: MountIdentity,
    control: VerificationControl<'_>,
) -> Result<(), ContextError> {
    if directory_mount_controlled(directory, control)? != wanted {
        return Err(ContextError::Changed);
    }
    Ok(())
}

fn normal_name(name: &OsStr) -> Result<(), ContextError> {
    require_child_name(name)?;
    if name.as_encoded_bytes().contains(&0) {
        return Err(IdentityError::InvalidName.into());
    }
    Ok(())
}

fn fixed_name(parent: Option<&OsStr>, name: &OsStr) -> bool {
    matches_builtin_secret_component(name.as_encoded_bytes())
        || parent.is_some_and(|parent| {
            matches_builtin_secret_pair(parent.as_encoded_bytes(), name.as_encoded_bytes())
        })
}

#[cfg(test)]
mod tests;
