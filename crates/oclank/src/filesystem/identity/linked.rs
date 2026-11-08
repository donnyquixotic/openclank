//! Linked worktree metadata is held and checked against its ordinary common directory.

use std::ffi::OsStr;
use std::path::Path;
use std::sync::Arc;

use super::layout::{CommonGitLayout, LayoutError};
use super::metadata::target::{BacklinkError, BacklinkTarget};
use super::metadata::{
    LocatorError, LocatorFile, LocatorKind, MetadataError, MetadataFile, MetadataKind,
};
use super::{DirectoryIdentity, IdentityError, same_directory};

/// Why selected metadata cannot supply the bounded reciprocal linked layout.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LinkedError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error(transparent)]
    Metadata(#[from] MetadataError),
    #[error(transparent)]
    Locator(#[from] LocatorError),
    #[error(transparent)]
    Backlink(#[from] BacklinkError),
    #[error("unsupported linked Git directory layout")]
    Unsupported,
}

/// Retained reciprocal metadata; selecting it does not establish a repository binding.
pub(crate) struct LinkedGitLayout {
    worktree: Arc<DirectoryIdentity>,
    private: Arc<DirectoryIdentity>,
    private_slot: Arc<DirectoryIdentity>,
    resolved_common: Arc<DirectoryIdentity>,
    common: CommonGitLayout,
    head: MetadataFile,
    pointer: LocatorFile,
    commondir: LocatorFile,
    backlink: LocatorFile,
    target: BacklinkTarget,
}

impl LinkedGitLayout {
    /// Selects a regular worktree pointer and the supported reciprocal private layout.
    pub(crate) fn open(worktree: &Arc<DirectoryIdentity>) -> Result<Self, LinkedError> {
        let pointer = LocatorFile::open(worktree, LocatorKind::Worktree)?;
        let private_path = Path::new(worktree.recorded_path()).join(pointer.target()?);
        let private = DirectoryIdentity::open(&private_path)?;
        let commondir = LocatorFile::open(&private, LocatorKind::CommonDirectory)?;
        let common_path = Path::new(private.recorded_path()).join(commondir.target()?);
        let resolved_common = DirectoryIdentity::open(&common_path)?;
        let repository_path = Path::new(resolved_common.recorded_path())
            .parent()
            .ok_or(LinkedError::Unsupported)?;
        let repository = DirectoryIdentity::open(repository_path)?;
        let common = CommonGitLayout::open(&repository)?;
        require_same(&resolved_common, common.git())?;
        let private_slot = private_slot(&private, common.git())?;
        let head = MetadataFile::open(&private, MetadataKind::Head)?;
        let backlink = LocatorFile::open(&private, LocatorKind::Backlink)?;
        let target = BacklinkTarget::open(&pointer, backlink.target()?)?;
        let mut selected = Self {
            worktree: Arc::clone(worktree),
            private,
            private_slot,
            resolved_common,
            common,
            head,
            pointer,
            commondir,
            backlink,
            target,
        };
        selected.recheck()?;
        Ok(selected)
    }

    /// Borrows the selected linked worktree root.
    pub(crate) const fn worktree(&self) -> &Arc<DirectoryIdentity> {
        &self.worktree
    }

    /// Borrows the ordinary main repository root.
    pub(crate) const fn repository(&self) -> &Arc<DirectoryIdentity> {
        self.common.repository()
    }

    /// Borrows the private directory selected by the original worktree pointer.
    pub(crate) const fn git(&self) -> &Arc<DirectoryIdentity> {
        &self.private
    }

    /// Borrows the ordinary main Git directory.
    pub(crate) const fn common(&self) -> &Arc<DirectoryIdentity> {
        self.common.git()
    }

    /// Borrows every original locator for screening its unnormalized target spelling.
    pub(super) const fn locators(&self) -> [&LocatorFile; 3] {
        [&self.pointer, &self.commondir, &self.backlink]
    }

    /// Rechecks original bytes, all native selections, structure and backlink identity.
    pub(crate) fn recheck(&mut self) -> Result<(), LinkedError> {
        #[cfg(target_os = "linux")]
        {
            self.recheck_controlled(super::native::control::VerificationControl::unbounded())
        }
        #[cfg(not(target_os = "linux"))]
        self.recheck_cold()
    }

    #[cfg(not(target_os = "linux"))]
    fn recheck_cold(&mut self) -> Result<(), LinkedError> {
        self.pointer.recheck()?;
        self.commondir.recheck()?;
        self.backlink.recheck()?;
        self.private_slot.recheck()?;
        self.resolved_common.recheck()?;
        self.common.recheck()?;
        self.head.recheck()?;
        require_same(&self.private, &self.private_slot)?;
        require_same(&self.resolved_common, self.common.git())?;
        self.target.recheck(&self.pointer)?;
        Ok(())
    }
}

fn private_slot(
    private: &Arc<DirectoryIdentity>,
    common: &Arc<DirectoryIdentity>,
) -> Result<Arc<DirectoryIdentity>, LinkedError> {
    let worktrees = common.open_child(OsStr::new("worktrees"))?;
    let path = Path::new(private.recorded_path());
    if path.parent().map(Path::as_os_str) != Some(OsStr::new(worktrees.recorded_path())) {
        return Err(LinkedError::Unsupported);
    }
    let name = path.file_name().ok_or(LinkedError::Unsupported)?;
    let selected = worktrees.open_child(name)?;
    require_same(private, &selected)?;
    Ok(selected)
}

fn require_same(first: &DirectoryIdentity, second: &DirectoryIdentity) -> Result<(), LinkedError> {
    if first.recorded_path() != second.recorded_path()
        || !same_directory(first.directory(), second.directory())?
    {
        return Err(LinkedError::Unsupported);
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(all(test, target_os = "macos"))]
mod unsupported;

#[cfg(target_os = "linux")]
mod frame;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) use frame::LinkedVerification;
