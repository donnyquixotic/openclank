//! User-authority directories must remain natively outside the selected repository roots.

use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::sync::Arc;

use super::native::control::VerificationControl;
use super::native::graph::{self, CheckedDirectories};
use super::native::{NativeDirectory, require_child_name};
use super::{Directory, DirectoryIdentity, IdentityError};

/// Why an existing directory cannot provide the required outside-root proof.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OutsideError {
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error("authority directory lies within a selected repository or worktree")]
    InsideRepository,
}

/// An existing native directory outside the retained repository and worktree selections.
pub(crate) struct OutsideDirectory {
    native: Arc<NativeDirectory>,
    repository: Arc<DirectoryIdentity>,
    worktree: Arc<DirectoryIdentity>,
}

impl OutsideDirectory {
    /// Binds an existing caller-selected directory without reading trusted contents.
    pub(crate) fn open_existing(
        path: &Path,
        repository: &Arc<DirectoryIdentity>,
        worktree: &Arc<DirectoryIdentity>,
    ) -> Result<Self, OutsideError> {
        repository.recheck()?;
        worktree.recheck()?;
        Self::bind(NativeDirectory::open(path)?, repository, worktree)
    }

    /// Selects a real namespace child and proves that child also remains outside.
    pub(crate) fn open_child(&self, name: &OsStr) -> Result<Self, OutsideError> {
        self.recheck()?;
        Self::bind(
            self.native.open_child(name)?,
            &self.repository,
            &self.worktree,
        )
    }

    /// Creates a private child or reuses a real child after checking containment.
    ///
    /// The caller synchronizes the child and its ancestors before publication.
    pub(crate) fn create_private_child(&self, name: &OsStr) -> Result<Self, OutsideError> {
        self.create_private_child_with(name, create_private_directory)
    }

    fn create_private_child_with(
        &self,
        name: &OsStr,
        create: impl FnOnce(&Directory, &OsStr) -> io::Result<()>,
    ) -> Result<Self, OutsideError> {
        require_child_name(name)?;
        self.recheck()?;
        let proposed = self.native.canonical_path().join(name);
        require_outside(&proposed, &self.repository, &self.worktree)?;
        if let Err(error) = create(self.native.directory(), name)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(IdentityError::Io(error).into());
        }
        self.open_child(name)
    }

    /// Borrows the exact native canonical path without a record or display conversion.
    pub(crate) fn canonical_path(&self) -> &Path {
        self.native.canonical_path()
    }

    /// Rechecks all original selections before this directory can be used.
    pub(crate) fn recheck(&self) -> Result<(), OutsideError> {
        self.recheck_controlled(VerificationControl::unbounded())
    }

    /// Rechecks this complete original outside owner with the operation's original controls.
    pub(in crate::filesystem::identity) fn recheck_controlled(
        &self,
        control: VerificationControl<'_>,
    ) -> Result<(), OutsideError> {
        graph::verify_roots_controlled(self.dependencies(), control, |checked| {
            self.recheck_within(&checked)
        })
    }

    /// Borrows every original repository, worktree and namespace selection dependency.
    pub(in crate::filesystem::identity) fn dependencies(&self) -> [&NativeDirectory; 3] {
        [&self.repository.native, &self.worktree.native, &self.native]
    }

    /// Checks original outside classification only within this exact dependency frame.
    pub(in crate::filesystem::identity) fn recheck_within(
        &self,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<(), OutsideError> {
        for directory in self.dependencies() {
            checked.require(directory)?;
        }
        require_outside(
            self.native.canonical_path(),
            &self.repository,
            &self.worktree,
        )
    }

    /// Borrows the retained native allocation without selecting its path again.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity) const fn native_selection(&self) -> &Arc<NativeDirectory> {
        &self.native
    }

    /// Checks one retained ancestor against this same original outside owner.
    #[cfg(target_os = "linux")]
    pub(in crate::filesystem::identity) fn recheck_ancestor_within(
        &self,
        ancestor: &NativeDirectory,
        checked: &CheckedDirectories<'_, '_>,
    ) -> Result<(), OutsideError> {
        self.recheck_within(checked)?;
        checked.require(ancestor)?;
        require_outside(ancestor.canonical_path(), &self.repository, &self.worktree)
    }

    /// Synchronizes this held directory while rechecking the outside-root selections.
    pub(crate) fn sync_all(&self) -> Result<(), OutsideError> {
        self.sync_with(NativeDirectory::sync_all)
    }

    fn sync_with(
        &self,
        synchronize: impl FnOnce(&NativeDirectory) -> Result<(), IdentityError>,
    ) -> Result<(), OutsideError> {
        self.recheck()?;
        synchronize(&self.native)?;
        self.recheck()
    }

    fn bind(
        native: Arc<NativeDirectory>,
        repository: &Arc<DirectoryIdentity>,
        worktree: &Arc<DirectoryIdentity>,
    ) -> Result<Self, OutsideError> {
        require_outside(native.canonical_path(), repository, worktree)?;
        let selected = Self {
            native,
            repository: Arc::clone(repository),
            worktree: Arc::clone(worktree),
        };
        selected.recheck()?;
        Ok(selected)
    }
}

fn create_private_directory(directory: &Directory, name: &OsStr) -> io::Result<()> {
    let builder = cap_std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use cap_std::fs::DirBuilderExt;

        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    directory.0.create_dir_with(name, &builder)
}

fn require_outside(
    path: &Path,
    repository: &DirectoryIdentity,
    worktree: &DirectoryIdentity,
) -> Result<(), OutsideError> {
    if path.starts_with(repository.recorded_path()) || path.starts_with(worktree.recorded_path()) {
        return Err(OutsideError::InsideRepository);
    }
    Ok(())
}

mod ancestors;
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported native protection cannot select a stored association"
    )
)]
pub(crate) mod association;
pub(crate) mod binding_file;
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported native protection cannot acquire a binding lock"
    )
)]
pub(crate) mod binding_lock;
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported native protection cannot retain binding-selected context origins"
    )
)]
pub(crate) mod context_origins;
mod creation;
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported native protection cannot construct a private namespace witness"
    )
)]
pub(crate) mod private;
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported protection cannot establish a held private file"
    )
)]
pub(crate) mod private_file;
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported native protection cannot establish an association scope"
    )
)]
pub(crate) mod scope;

#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported native protection cannot select sources under a binding lock"
    )
)]
pub(crate) mod source_names;
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        dead_code,
        reason = "Unsupported native protection cannot construct a trusted source snapshot"
    )
)]
pub(crate) mod source_snapshot;

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

#[cfg(target_os = "linux")]
pub(in crate::filesystem::identity) mod byte_comparison;
